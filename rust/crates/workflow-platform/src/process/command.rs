//! Running a program with its output captured, and ending it.

use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind, Read, Write};
use std::os::fd::BorrowedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::time::Duration;

use workflow_core::sys_access::{self, PollFd, Signal};

use super::launcher::{first_that_starts, Report};
use super::{Deadline, Error, Interrupted, Interrupts, StartError, StartPart};

/// How long a child of the terminal's group may take to end by the Ctrl-C it got too.
const INTERRUPT_GRACE: Duration = Duration::from_millis(250);
/// How long the output of a killed program is still read.
const DRAIN: Duration = Duration::from_secs(2);
/// The pauses between two looks at a program whose end no pipe shows: doubled up to the last.
const FIRST_PAUSE: Duration = Duration::from_micros(500);
const LAST_PAUSE: Duration = Duration::from_millis(50);
/// What a program has at least to end after its input was closed.
const LAST_LOOK: Duration = Duration::from_millis(1);
/// A write of this size never blocks on a pipe that `poll` calls writable.
const CHUNK: usize = 4096;

/// The process group a program runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// Ours, which gets the terminal's Ctrl-C too. Only the program itself is ever killed.
    TerminalGroup,
    /// The group of a session of its own, which is ended as a whole.
    OwnSession(Stop),
}

/// How a program in its own session is ended on a timeout or a Ctrl-C.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// SIGKILL at once.
    Kill,
    /// SIGTERM, then SIGKILL when the leader has ended or after `grace`.
    Terminate { grace: Duration },
}

/// The standard input of a program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Input {
    Null,
    Inherit,
    Bytes(Vec<u8>),
}

/// What a program that is handed over ([`Command::hand_over`]) gets.
#[derive(Debug)]
pub struct Streams<'a> {
    /// With a `lock` this is the read end of a pipe. The caller must close its own read end once
    /// [`Command::hand_over`] returns: while it is open, a program that ends without reading
    /// breaks no pipe, and a writer of more than the pipe holds waits for ever.
    pub input: BorrowedFd<'a>,
    /// It gets this one too, the same open file, under a number of 3 or higher: a `flock` on it
    /// is held until the last process that has it ends.
    pub lock: Option<BorrowedFd<'a>>,
    pub output: Stdio,
    pub errors: Stdio,
}

/// A program to run. Without other settings it runs in the terminal's group, with our
/// environment and working directory, no input and no timeout.
#[derive(Clone, Debug)]
pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    env: Option<Vec<(OsString, OsString)>>,
    directory: Option<PathBuf>,
    input: Input,
    place: Place,
    timeout: Option<Duration>,
    end_group: bool,
}

/// A program that ended, or was ended by its timeout.
#[derive(Clone, Debug)]
pub struct Finished {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// The program or a process that holds its output was still there at the deadline. The
    /// status can then be a success.
    pub timed_out: bool,
}

impl Finished {
    /// Whether it ended in time and with status 0.
    pub fn success(&self) -> bool {
        self.status.success() && !self.timed_out
    }
}

impl Command {
    /// `program` is searched in the `PATH` of the program's own environment, as Popen does.
    pub fn new(program: impl AsRef<OsStr>) -> Command {
        Command {
            program: program.as_ref().to_owned(),
            args: Vec::new(),
            env: None,
            directory: None,
            input: Input::Null,
            place: Place::TerminalGroup,
            timeout: None,
            end_group: false,
        }
    }

    pub fn arg(self, arg: impl AsRef<OsStr>) -> Command {
        self.args([arg])
    }

    pub fn args(mut self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Command {
        self.args
            .extend(args.into_iter().map(|a| a.as_ref().to_owned()));
        self
    }

    /// The whole environment, instead of ours.
    pub fn env<K: AsRef<OsStr>, V: AsRef<OsStr>>(
        mut self,
        env: impl IntoIterator<Item = (K, V)>,
    ) -> Command {
        let own = |(k, v): (K, V)| (k.as_ref().to_owned(), v.as_ref().to_owned());
        self.env = Some(env.into_iter().map(own).collect());
        self
    }

    pub fn directory(mut self, directory: impl AsRef<Path>) -> Command {
        self.directory = Some(directory.as_ref().to_owned());
        self
    }

    pub fn input(mut self, input: Input) -> Command {
        self.input = input;
        self
    }

    pub fn place(mut self, place: Place) -> Command {
        self.place = place;
        self
    }

    pub fn timeout(mut self, timeout: Duration) -> Command {
        self.timeout = Some(timeout);
        self
    }

    /// In a session of its own: also kill what the program left in its group when it ended.
    pub fn end_group(mut self) -> Command {
        self.end_group = true;
        self
    }

    /// Start the program and wait for it.
    pub fn run(&self, interrupts: &Interrupts) -> Result<Finished, Error> {
        self.spawn(interrupts)?.finish(interrupts, self.timeout)
    }

    /// Check for a Ctrl-C and start the program. In its own session, that session exists when
    /// this returns, and the child's id is the id of its group.
    pub fn spawn(&self, interrupts: &Interrupts) -> Result<Child, Error> {
        interrupts.check()?;
        self.refuse_bad_strings()?;
        match self.place {
            Place::TerminalGroup => {
                let path = match &self.env {
                    None => std::env::var_os("PATH"),
                    Some(env) => last_value(env, "PATH"),
                };
                first_that_starts(&self.program, path.as_deref(), |candidate| {
                    let mut command = std::process::Command::new(candidate);
                    command.arg0(&self.program);
                    self.start(command)
                })
                .map_err(|e| self.blame(e).into())
            }
            Place::OwnSession(_) => {
                let report = Report::new().map_err(of_the_launcher)?;
                let command = report.command(&self.program).map_err(of_the_launcher)?;
                let child = self.start(command).map_err(|e| self.blame(e))?;
                match report.wait(child.pid())? {
                    Ok(()) => Ok(child),
                    Err(e) => {
                        drop(child);
                        if e.part == StartPart::Launcher {
                            // Until it has its session, the terminal's Ctrl-C ends it too.
                            interrupts.check()?;
                        }
                        Err(e.into())
                    }
                }
            }
        }
    }

    /// Start the program in a session of its own and leave it to the caller: nothing is
    /// captured, no Ctrl-C is looked at, and dropping the child ends nothing. Only the program,
    /// its arguments, the environment and the directory count here.
    ///
    /// The session exists when this returns. The program gets the `streams` and no other
    /// descriptor of this process. Without a program there is no process left.
    pub fn hand_over(&self, streams: Streams<'_>) -> Result<std::process::Child, StartError> {
        self.refuse_bad_strings()?;
        let report = Report::new().map_err(of_the_launcher)?;
        let pipe = streams.lock.and(Some(streams.input));
        let slot = streams.lock.unwrap_or(streams.input);
        let slot = slot.try_clone_to_owned().map_err(of_the_launcher)?;
        let command = report.handover(&self.program, pipe);
        let mut command = command.map_err(of_the_launcher)?;
        self.configure(&mut command);
        command
            .stdin(slot)
            .stdout(streams.output)
            .stderr(streams.errors);
        let mut child = command.spawn().map_err(|e| self.blame(e))?;
        let started = report.wait(child.id() as i32);
        let error = match started.unwrap_or_else(|e| Err(of_the_launcher(e))) {
            Ok(()) => return Ok(child),
            Err(e) => e,
        };
        let _ = child.kill();
        let _ = child.wait();
        Err(error)
    }

    /// The arguments, the environment and the directory.
    fn configure(&self, command: &mut std::process::Command) {
        command.args(&self.args);
        if let Some(env) = &self.env {
            command
                .env_clear()
                .envs(env.iter().map(|(name, value)| (name, value)));
        }
        if let Some(directory) = &self.directory {
            command.current_dir(directory);
        }
    }

    fn start(&self, mut command: std::process::Command) -> io::Result<Child> {
        self.configure(&mut command);
        command
            .stdin(match self.input {
                Input::Null => Stdio::null(),
                Input::Inherit => Stdio::inherit(),
                Input::Bytes(_) => Stdio::piped(),
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut process = command.spawn()?;
        let input = match &self.input {
            Input::Bytes(bytes) => bytes.clone(),
            _ => Vec::new(),
        };
        Ok(Child {
            pipes: Pipes {
                input: process.stdin.take().map(|pipe| (pipe, input, 0)),
                stdout: process.stdout.take(),
                stderr: process.stderr.take(),
                stdout_bytes: Vec::new(),
                stderr_bytes: Vec::new(),
                hold_input: false,
            },
            process,
            also_kill: None,
            place: self.place,
            end_group: self.end_group,
            reaped: false,
        })
    }

    /// What Popen refuses with a `ValueError`.
    fn refuse_bad_strings(&self) -> Result<(), StartError> {
        let env = self.env.iter().flatten();
        let nul = std::iter::once(&self.program)
            .chain(&self.args)
            .chain(env.clone().flat_map(|(name, value)| [name, value]))
            .any(|text| text.as_bytes().contains(&0));
        let message = if nul {
            "embedded null byte"
        } else if env.clone().any(|(name, _)| name.as_bytes().contains(&b'=')) {
            "illegal environment variable name"
        } else {
            return Ok(());
        };
        Err(StartError {
            part: StartPart::Program,
            error: io::Error::new(ErrorKind::InvalidInput, message),
        })
    }

    /// The system does not say whether the directory or the program failed.
    fn blame(&self, error: io::Error) -> StartError {
        let entered = |directory: &PathBuf| {
            directory.is_dir() && sys_access::executable(directory).unwrap_or(false)
        };
        let part = if self.directory.as_ref().is_none_or(entered) {
            StartPart::Program
        } else {
            StartPart::Directory
        };
        StartError { part, error }
    }
}

/// The program was not started.
fn of_the_launcher(error: io::Error) -> StartError {
    StartError {
        part: StartPart::Launcher,
        error,
    }
}

fn last_value(env: &[(OsString, OsString)], name: &str) -> Option<OsString> {
    let found = env.iter().rev().find(|(key, _)| key == name);
    found.map(|(_, value)| value.clone())
}

/// Says whether the standard output read so far is the answer that a program waits with its input
/// open for.
pub type Accepts<'a> = &'a mut dyn FnMut(&[u8]) -> bool;

/// A started program. Dropping it kills it, or its whole session, and reaps it.
pub struct Child {
    process: std::process::Child,
    place: Place,
    end_group: bool,
    pipes: Pipes,
    also_kill: Option<Box<dyn Fn()>>,
    /// Until then the id of the process, and so of its group, cannot be reused.
    reaped: bool,
}

impl Child {
    /// The process id; in its own session also the id of its group and session.
    pub fn pid(&self) -> i32 {
        self.process.id() as i32
    }

    /// Call `kill` at every end of the program, for processes of it that left its group: before the
    /// reap, also when the child is dropped, and after a timeout once more when its output was
    /// read. It must not panic.
    pub fn also_kill(&mut self, kill: impl Fn() + 'static) {
        self.also_kill = Some(Box::new(kill));
    }

    /// Wait until the program ended and its output is complete. At the deadline or on a Ctrl-C
    /// it is ended as its [`Place`] says.
    ///
    /// A program that ended before the Ctrl-C was seen counts: the next check sees it. But when
    /// a program of the terminal's group failed, a pending Ctrl-C is the reason to give.
    pub fn finish(
        self,
        interrupts: &Interrupts,
        timeout: Option<Duration>,
    ) -> Result<Finished, Error> {
        self.finish_with(interrupts, timeout, None)
    }

    /// The same, but the input stays open after its last byte until `accepts` takes the standard
    /// output read so far, or the program closes both outputs. After a timeout, what was read
    /// while the input was open is lost.
    pub fn finish_conversation(
        self,
        interrupts: &Interrupts,
        timeout: Option<Duration>,
        accepts: Accepts,
    ) -> Result<Finished, Error> {
        self.finish_with(interrupts, timeout, Some(accepts))
    }

    fn finish_with(
        mut self,
        interrupts: &Interrupts,
        timeout: Option<Duration>,
        accepts: Option<Accepts>,
    ) -> Result<Finished, Error> {
        let deadline = Deadline::after(timeout);
        let mut early = (Vec::new(), Vec::new());
        let ended = match accepts {
            None => self.collect(interrupts, deadline),
            Some(accepts) => self
                .converse(interrupts, deadline, accepts)
                .and_then(|done| {
                    early.0 = std::mem::take(&mut self.pipes.stdout_bytes);
                    early.1 = std::mem::take(&mut self.pipes.stderr_bytes);
                    Ok(done && self.collect(interrupts, deadline.at_least(LAST_LOOK))?)
                }),
        };
        let in_time = match ended {
            Err(Error::Interrupted) => {
                self.end_interrupted(interrupts);
                return Err(Error::Interrupted);
            }
            other => other?,
        };
        let status = if in_time {
            if self.end_group {
                // Before the reap, while the id still names this group.
                self.signal_session(Signal::Kill);
            }
            self.kill_others();
            self.reap()?
        } else {
            early = (Vec::new(), Vec::new());
            let status = self.end(interrupts)?;
            let drained = self.drain(interrupts);
            self.kill_others();
            drained?;
            status
        };
        if self.place == Place::TerminalGroup && !status.success() {
            interrupts.check()?;
        }
        Ok(Finished {
            status,
            stdout: [early.0, std::mem::take(&mut self.pipes.stdout_bytes)].concat(),
            stderr: [early.1, std::mem::take(&mut self.pipes.stderr_bytes)].concat(),
            timed_out: !in_time,
        })
    }

    /// End the program now, as its [`Place`] says, and drop its output. A Ctrl-C ends only the
    /// grace period; it is returned after the kill and the reap.
    pub fn stop(mut self, interrupts: &Interrupts) -> Result<ExitStatus, Error> {
        self.end(interrupts)
    }

    /// Write the input and read the output until `accepts` takes it or both outputs are closed
    /// (`true`), or the deadline (`false`). The input is closed at the end.
    fn converse(
        &mut self,
        interrupts: &Interrupts,
        deadline: Deadline,
        accepts: Accepts,
    ) -> Result<bool, Error> {
        interrupts.check_scripted()?;
        self.pipes.hold_input = true;
        let done = loop {
            if self.pipes.input_is_written()
                && (self.pipes.at_end() || accepts(&self.pipes.stdout_bytes))
            {
                break true;
            }
            if deadline.passed() {
                break false;
            }
            if self.pipes.transfer(interrupts, deadline.left())? {
                interrupts.check()?;
            }
        };
        self.pipes.hold_input = false;
        self.pipes.input = None;
        Ok(done)
    }

    /// Move input and output until the program ended (`true`) or the deadline (`false`).
    fn collect(&mut self, interrupts: &Interrupts, deadline: Deadline) -> Result<bool, Error> {
        interrupts.check_scripted()?;
        let mut pause = FIRST_PAUSE;
        loop {
            let mut timeout = deadline.left();
            if self.pipes.at_end() {
                if self.has_exited()? {
                    return Ok(true);
                }
                timeout = Some(timeout.map_or(pause, |left| left.min(pause)));
                pause = (pause * 2).min(LAST_PAUSE);
            }
            if deadline.passed() {
                return Ok(false);
            }
            if self.pipes.transfer(interrupts, timeout)? && !self.is_complete(interrupts)? {
                interrupts.check()?;
            }
        }
    }

    /// Whether the program ended and everything it wrote can be read without waiting.
    fn is_complete(&mut self, interrupts: &Interrupts) -> io::Result<bool> {
        if !self.has_exited()? {
            return Ok(false);
        }
        // Bounded: another process may hold the pipes and go on writing.
        let deadline = Deadline::after(Some(LAST_PAUSE));
        while !self.pipes.at_end() && !deadline.passed() {
            let before = self.pipes.received();
            self.pipes.transfer(interrupts, Some(Duration::ZERO))?;
            if self.pipes.received() == before && !self.pipes.at_end() {
                return Ok(false);
            }
        }
        Ok(self.pipes.at_end())
    }

    fn end_interrupted(&mut self, interrupts: &Interrupts) {
        if self.place == Place::TerminalGroup {
            let _ = self.await_exit(interrupts, INTERRUPT_GRACE);
        }
        // A second Ctrl-C has done its work: it ended the wait.
        let _ = self.end(interrupts);
    }

    /// The kill and the reap happen in every case; an interrupt is returned after them.
    fn end(&mut self, interrupts: &Interrupts) -> Result<ExitStatus, Error> {
        let waited = match self.place {
            Place::OwnSession(Stop::Terminate { grace }) => {
                self.signal_session(Signal::Terminate);
                self.await_exit(interrupts, grace)
            }
            _ => Ok(()),
        };
        let status = self.kill_and_reap();
        waited?;
        Ok(status?)
    }

    fn await_exit(&self, interrupts: &Interrupts, grace: Duration) -> Result<(), Interrupted> {
        interrupts.check()?;
        let deadline = Deadline::after(Some(grace));
        let mut pause = FIRST_PAUSE;
        while !deadline.passed() && !self.has_exited().unwrap_or(false) {
            let left = deadline.left().unwrap_or_default();
            match interrupts.poll(&mut [], Some(left.min(pause))) {
                Ok(false) => {}
                Ok(true) => interrupts.check()?,
                Err(_) => std::thread::sleep(left.min(pause)),
            }
            pause = (pause * 2).min(LAST_PAUSE);
        }
        Ok(())
    }

    fn kill_and_reap(&mut self) -> io::Result<ExitStatus> {
        self.signal_session(Signal::Kill);
        // The program itself, also when its group could not be signalled.
        let _ = self.process.kill();
        self.kill_others();
        self.reap()
    }

    fn kill_others(&self) {
        if let Some(kill) = &self.also_kill {
            kill();
        }
    }

    /// Signal the whole session's group. A group that is gone or not ours to signal is not an
    /// error, as in Python.
    fn signal_session(&self, signal: Signal) {
        if self.place != Place::TerminalGroup && !self.reaped {
            let _ = sys_access::signal_group(self.pid(), signal);
        }
    }

    fn has_exited(&self) -> io::Result<bool> {
        Ok(self.reaped || sys_access::has_exited(self.pid())?)
    }

    fn reap(&mut self) -> io::Result<ExitStatus> {
        let status = self.process.wait();
        self.reaped = true;
        status
    }

    /// Read what a killed program left, for a bounded time: a process that left the group may
    /// still hold the pipes.
    fn drain(&mut self, interrupts: &Interrupts) -> Result<(), Error> {
        interrupts.check()?;
        self.pipes.input = None;
        let deadline = Deadline::after(Some(DRAIN));
        while !self.pipes.at_end() && !deadline.passed() {
            if self.pipes.transfer(interrupts, deadline.left())? {
                interrupts.check()?;
            }
        }
        Ok(())
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.kill_and_reap();
        }
    }
}

/// Our ends of a program's pipes; `None` once closed.
struct Pipes {
    /// The bytes, and how many of them are written.
    input: Option<(ChildStdin, Vec<u8>, usize)>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    stdout_bytes: Vec<u8>,
    stderr_bytes: Vec<u8>,
    /// Leave the input open when all of it is written.
    hold_input: bool,
}

impl Pipes {
    /// Whether nothing is left to write: also when the program closed its end.
    fn input_is_written(&self) -> bool {
        !matches!(&self.input, Some((_, bytes, written)) if *written < bytes.len())
    }

    /// Whether the output is complete.
    fn at_end(&self) -> bool {
        self.stdout.is_none() && self.stderr.is_none()
    }

    fn received(&self) -> usize {
        self.stdout_bytes.len() + self.stderr_bytes.len()
    }

    /// Wait once, then move what can be moved without blocking. The answer is that of
    /// [`Interrupts::poll`].
    fn transfer(&mut self, interrupts: &Interrupts, timeout: Option<Duration>) -> io::Result<bool> {
        let written = self.input_is_written();
        if written && !self.hold_input {
            self.input = None;
        }
        // A held input is always ready.
        let unwritten = self.input.as_ref().filter(|_| !written);
        let mut fds = Vec::with_capacity(3);
        fds.extend(self.stdout.as_ref().map(PollFd::readable));
        fds.extend(self.stderr.as_ref().map(PollFd::readable));
        fds.extend(unwritten.map(|(pipe, ..)| PollFd::writable(pipe)));
        let signalled = interrupts.poll(&mut fds, timeout)?;
        let mut ready = fds.iter().map(PollFd::is_ready).collect::<Vec<_>>();
        ready.reverse();
        // In the order in which they were added.
        if self.stdout.is_some() && ready.pop() == Some(true) {
            read_some(&mut self.stdout, &mut self.stdout_bytes)?;
        }
        if self.stderr.is_some() && ready.pop() == Some(true) {
            read_some(&mut self.stderr, &mut self.stderr_bytes)?;
        }
        if ready.pop() == Some(true) {
            write_some(&mut self.input)?;
        }
        Ok(signalled)
    }
}

fn read_some(pipe: &mut Option<impl Read>, bytes: &mut Vec<u8>) -> io::Result<()> {
    let mut block = [0; 65536];
    let Some(open) = pipe else { return Ok(()) };
    match open.read(&mut block) {
        Ok(0) => *pipe = None,
        Ok(n) => bytes.extend_from_slice(&block[..n]),
        Err(e) if e.kind() == ErrorKind::Interrupted => {}
        Err(e) => return Err(e),
    }
    Ok(())
}

fn write_some(input: &mut Option<(ChildStdin, Vec<u8>, usize)>) -> io::Result<()> {
    let Some((pipe, bytes, written)) = input else {
        return Ok(());
    };
    let end = bytes.len().min(*written + CHUNK);
    match pipe.write(&bytes[*written..end]) {
        Ok(n) => *written += n,
        Err(e) if e.kind() == ErrorKind::Interrupted => {}
        // The program does not read its input: not an error, as in Python.
        Err(e) if e.kind() == ErrorKind::BrokenPipe => *input = None,
        Err(e) => return Err(e),
    }
    Ok(())
}
