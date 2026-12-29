//! `launch`: start one worker and its anchor, and supervise them until everything has ended.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::Child;
use std::time::{Duration, Instant};

use workflow_core::entropy;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os::{oserror, oserror_text};
use workflow_core::pyfmt::{py_repr_str, shutil};
use workflow_core::state_reader::py_repr_path;
use workflow_core::sys_access::{self, Signal};
use workflow_platform::process::{self, StartError, StartPart, Streams};

use super::supervision::{
    catching, os_error, unless_gone, Caller, Check, Host, Job, Role, Stop, Supervised, Supervision,
    System, Timing, World,
};
use super::{
    anchor_is_ready, assert_not_user_only, capture_worker_process, end_anchor, end_drained_group,
    kill::KILL_POLL, kill_process_group, reaper, spawn_anchor, worker_argv, write_task,
    ChildSubreaper, LaunchChildren, Ownership, PrivateSupervisorLock, KILL_SETTLE, OWNERSHIP_VAR,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::{inherited_environ, reaches_a_worker, target};
use crate::runtime::Raised;
use crate::value::Value;

/// One fresh worker.
#[derive(Clone, Debug)]
pub struct Launch<'a> {
    pub task: &'a str,
    /// The repository that it works in.
    pub cwd: &'a Path,
    pub permission_mode: &'a str,
    /// The time for everything that the worker owns, in seconds. When it is over, all of it is
    /// ended. `None` waits as long as it takes.
    pub timeout: Option<f64>,
    /// Two files that exist. The worker appends its output to them itself.
    pub stdout_path: &'a Path,
    pub stderr_path: &'a Path,
    /// `claude` when `None` or empty.
    pub claude_bin: Option<&'a str>,
    /// The worker and the anchor inherit it, so that it stays held while one of them lives.
    pub lifecycle_lock: Option<&'a File>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub disallowed_tools: &'a [String],
    /// A new one when `None` or empty.
    pub ownership_tag: Option<&'a str>,
    /// The lock that the caller holds as the job's supervisor; a private one when `None`.
    pub supervisor_lock: Option<&'a Path>,
    pub timing: Timing,
}

impl<'a> Launch<'a> {
    pub fn new(
        task: &'a str,
        cwd: &'a Path,
        permission_mode: &'a str,
        stdout_path: &'a Path,
        stderr_path: &'a Path,
    ) -> Launch<'a> {
        Launch {
            task,
            cwd,
            permission_mode,
            timeout: None,
            stdout_path,
            stderr_path,
            claude_bin: None,
            lifecycle_lock: None,
            model: None,
            effort: None,
            disallowed_tools: &[],
            ownership_tag: None,
            supervisor_lock: None,
            timing: Timing::default(),
        }
    }
}

/// Start the worker of `launch` and supervise it until it and everything it owns have ended, or
/// until [`Timing::drain_detach_seconds`] after its own end.
///
/// - A `UserOnlyCommandError` comes before anything is started.
/// - A `WorkerLaunchError` says that the worker or its anchor could not be started. Neither runs.
/// - An error of [`Caller::on_spawn`] or [`Caller::on_group_drain`] ends the worker and
///   everything it owns, and so does one of [`Caller::on_state_change`] that is no interrupt.
/// - An interrupt before the anchor was started ends the worker. A later one ends nothing: the
///   worker goes on, and [`reattach`](super::reattach) picks it up.
/// - Any other error, of a file that cannot be read for instance, ends nothing either.
pub fn launch<C: Caller>(launch: &Launch<'_>, caller: &mut C) -> Result<Supervised, C::Error> {
    start(launch, caller).map_err(Stop::into_error)
}

fn start<C: Caller>(launch: &Launch<'_>, caller: &mut C) -> Result<Supervised, Stop<C::Error>> {
    assert_not_user_only(launch.task)?;
    let bin = launch.claude_bin.filter(|bin| !bin.is_empty());
    let bin = bin.unwrap_or("claude");
    let program = worker_program(bin, launch.cwd)?;
    let tag = match launch.ownership_tag.filter(|tag| !tag.is_empty()) {
        Some(tag) => tag.to_owned(),
        None => new_tag().map_err(os_error)?,
    };
    // Dropped in the reverse order: the last sweep comes after the subreaper's end.
    let private;
    let supervisor_lock = match launch.supervisor_lock {
        Some(path) => path,
        None => {
            private = PrivateSupervisorLock::take()?;
            private.path()
        }
    };
    let reaper = reaper();
    let mut children = LaunchChildren::new(reaper);
    let subreaper = ChildSubreaper::enter();
    reaper.reap_adopted();
    let mut baseline = reaper.own_children();
    children.baseline = Some(baseline.clone());

    let (stdin, mut write_end) = io::pipe().map_err(os_error)?;
    caller.check_interrupt().map_err(Stop::Caller)?;
    let (command, [stdout, stderr]) = worker_command(launch, (bin, &program), &tag)?;
    let held = reaper.hold();
    let spawned = command.hand_over(Streams {
        input: stdin.as_fd(),
        lock: launch.lifecycle_lock.map(File::as_fd),
        output: stdout.into(),
        errors: stderr.into(),
    });
    let mut worker = match spawned {
        Ok(child) => OwnChild::new(child),
        Err(e) => {
            // Until it has its session, the terminal's Ctrl-C ends it too.
            caller.check_interrupt().map_err(Stop::Caller)?;
            return Err(launch_error(bin, &start_error_text(&e, launch.cwd, bin)).into());
        }
    };
    children.add(worker.pid(), None);
    drop((held, stdin));

    // From here on a worker runs: whatever fails or panics must end it.
    let mut anchor = None;
    let mut process = None;
    let started = catching(|| {
        let process = process.insert(capture_worker_process(reaper.proc_root(), worker.pid()));
        children.add(worker.pid(), process.start_ticks.clone());
        let mut check = || caller.check_interrupt().map_err(Stop::Caller);
        write_task(&mut write_end, launch.task, &mut check)?;
        check()?;
        let _held = reaper.hold();
        let (lock, timing) = (launch.lifecycle_lock, &launch.timing);
        let child = spawn_anchor(&write_end, process, &tag, supervisor_lock, lock, timing);
        let child = match child {
            Ok(child) => anchor.insert(OwnChild::new(child)),
            Err(e) => {
                caller.check_interrupt().map_err(Stop::Caller)?;
                let program = std::env::current_exe().unwrap_or_default();
                let text = start_error_text(&e, Path::new("/"), &program.to_string_lossy());
                let message = format!("could not start the worker's stdin anchor: {text}");
                return Err(anchor_error(bin, message, &text).into());
            }
        };
        children.add(child.pid(), None);
        Ok(())
    });
    // The anchor has it now.
    drop(write_end);
    let started = started.map_err(|stop| match stop {
        Stop::Own(e) if e.is_a("OSError") => {
            let message = format!("could not start the worker's stdin anchor: {e}");
            anchor_error(bin, message, &e.to_string()).into()
        }
        stop => stop,
    });
    let started = started.and_then(|()| {
        catching(|| {
            let (Some(process), Some(anchor)) = (&process, &anchor) else {
                unreachable!("both were started")
            };
            let anchor = capture_worker_process(reaper.proc_root(), anchor.pid());
            let told = caller.on_spawn(process, &anchor, &tag);
            told.map_err(Stop::Caller)
        })
    });
    let group = process.as_ref().and_then(|p| p.pgid).filter(|id| *id != 0);
    let group = group.unwrap_or(worker.pid());
    baseline.extend(anchor.as_ref().map(OwnChild::pid));
    let (process, anchor) = match (started, process, anchor) {
        (Ok(()), Some(process), Some(anchor)) => (process, anchor),
        (started, _, anchor) => {
            worker.kill_group()?;
            if let Some(mut anchor) = anchor {
                end_anchor(&mut anchor.child);
            }
            reaper.reap_killed_children(&baseline, group, &[]);
            return Err(started.expect_err("something was not started"));
        }
    };

    let adopting = subreaper.is_enabled();
    let ownership = Ownership::new(&tag, &process, Some(anchor.pid()), baseline, adopting);
    let (stdout, stderr) = (launch.stdout_path, launch.stderr_path);
    let world = Launched {
        job: Job::new(process, ownership, reaper, stdout, stderr)?,
        worker,
        anchor,
        children: &children,
    };
    let timing = launch.timing.clone();
    let supervision = Supervision::new(caller, world, Role::Launched, timing, launch.timeout);
    let ended = supervision.run(false)?;
    Ok(ended.expect("a launched worker is classified"))
}

fn new_tag() -> io::Result<String> {
    let mut bytes = [0; 8];
    entropy::random_bytes(&mut bytes)?;
    let hex = bytes.map(|byte| format!("{byte:02x}"));
    Ok(format!("launch-{}", hex.concat()))
}

/// What to start for the worker's program `bin`. A name is looked up outside the repository, although the
/// worker itself has the whole `PATH`: the name stays when it leads to the same file there. A path stays as
/// it is.
fn worker_program(bin: &str, cwd: &Path) -> Result<OsString, Raised> {
    if bin.contains('/') {
        return Ok(bin.into());
    }
    let folders = target::folders_around(cwd);
    let Some(found) = target::which_outside(bin, &folders)? else {
        let shown = py_repr_str(bin);
        let left_out = target::left_out(bin, &folders)?;
        let message = format!(
            "could not launch the Claude worker ({shown}): it was not found on PATH{left_out}"
        );
        return Err(anchor_error(bin, message, "not found on PATH"));
    };
    let first = shutil::which(std::env::var_os("PATH"), bin)?;
    Ok(match first.as_ref() == Some(&found) {
        true => bin.into(),
        false => found,
    })
}

/// The worker's program with the Controller's own environment, and the files for its output. It gets the
/// tag, but neither `PYTHONPATH` nor the `GIT_*` variables that [`reaches_a_worker`] does not name.
fn worker_command(
    launch: &Launch<'_>,
    (bin, program): (&str, &OsStr),
    tag: &str,
) -> Result<(process::Command, [File; 2]), Raised> {
    let open = |path: &Path| {
        refuse_nul_path(path, Some("open"))?;
        let file = OpenOptions::new().append(true).open(path);
        file.map_err(|e| launch_error(bin, &oserror_text(&e, Some(path), None)))
    };
    let streams = [open(launch.stdout_path)?, open(launch.stderr_path)?];
    let argv = worker_argv(
        bin,
        launch.permission_mode,
        launch.model,
        launch.effort,
        launch.disallowed_tools,
    );
    let mut tags = OsString::new();
    if let Some(inherited) = std::env::var_os(OWNERSHIP_VAR).filter(|tags| !tags.is_empty()) {
        tags = inherited;
        tags.push(":");
    }
    tags.push(tag);
    let words = argv.iter().map(OsStr::new);
    let words = words.chain([launch.cwd.as_os_str(), &tags]);
    if { words }.any(|word| word.as_bytes().contains(&0)) {
        let e = WorkflowError::builtin("ValueError", "embedded null byte");
        return Err(e.into());
    }
    // An entry that starts with `=` has an empty name here, which no program can look up.
    let kept = |name: &OsString| {
        let is_own = name == "PYTHONPATH" || name == OWNERSHIP_VAR || name.is_empty();
        !is_own && reaches_a_worker(name.as_bytes())
    };
    let env = inherited_environ().into_iter();
    let env = env.filter(|(name, _)| kept(name));
    let command = process::Command::new(program)
        .args(&argv[1..])
        .directory(launch.cwd)
        .env(env.chain([(OWNERSHIP_VAR.into(), tags)]));
    Ok((command, streams))
}

/// `str` of the error that `Popen` raises: it names the directory or the program that failed.
fn start_error_text(e: &StartError, cwd: &Path, program: &str) -> String {
    const EAGAIN: i32 = 11;
    if e.error.raw_os_error().is_none() {
        return e.error.to_string();
    }
    let text = oserror_text(&e.error, None, None);
    match e.part {
        // There was no process at all.
        _ if e.error.raw_os_error() == Some(EAGAIN) => text,
        StartPart::Launcher => text,
        StartPart::Directory => format!("{text}: PosixPath({})", py_repr_path(cwd)),
        StartPart::Program => format!("{text}: {}", py_repr_str(program)),
    }
}

fn launch_error(bin: &str, error: &str) -> Raised {
    let shown = py_repr_str(bin);
    let message = format!("could not launch the Claude worker ({shown}): {error}");
    anchor_error(bin, message, error)
}

fn anchor_error(bin: &str, message: String, error: &str) -> Raised {
    let text = |text: &str| Value::Str(text.to_owned());
    let evidence = vec![
        ("claude_bin".to_owned(), text(bin)),
        ("os_error".to_owned(), text(error)),
    ];
    let e = ControllerError::new(ErrorKind::WorkerLaunchError, message);
    e.with_evidence(evidence).into()
}

/// A child of this process, which nobody else reaps, as Python's `Popen` has one.
struct OwnChild {
    child: Child,
    /// Its exit status, negative after a signal.
    status: Option<i32>,
}

impl OwnChild {
    fn new(child: Child) -> OwnChild {
        OwnChild {
            child,
            status: None,
        }
    }

    fn pid(&self) -> i32 {
        self.child.id() as i32
    }

    fn has_ended(&mut self) -> bool {
        // Not known is not ended.
        self.poll().unwrap_or(false)
    }

    fn poll(&mut self) -> io::Result<bool> {
        const ECHILD: i32 = 10;
        if self.status.is_none() {
            self.status = match self.child.try_wait() {
                Ok(status) => status.and_then(|s| s.code().or(s.signal().map(|n| -n))),
                // Something else reaped it. SIGCHLD is not ignored (`keep_exit_codes`).
                Err(error) if error.raw_os_error() == Some(ECHILD) => Some(0),
                Err(error) => return Err(error),
            };
        }
        Ok(self.status.is_some())
    }

    /// SIGKILL its group, and reap it.
    fn kill_group(&mut self) -> Result<(), WorkflowError> {
        kill_process_group(self.pid())?;
        while !self.poll().map_err(|error| oserror(&error, None, None))? {
            // Not `wait`: it would lose the status of a child that the system reaped.
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }
}

/// The world of the Controller that started the worker.
struct Launched<'a> {
    job: Job,
    worker: OwnChild,
    anchor: OwnChild,
    children: &'a LaunchChildren,
}

impl World for Launched<'_> {
    type Host = System;

    fn host(&self) -> &System {
        &System
    }
    fn job(&self) -> &Job {
        &self.job
    }
    fn job_mut(&mut self) -> &mut Job {
        &mut self.job
    }

    fn worker_ended(&mut self) -> bool {
        self.worker.has_ended()
    }

    fn returncode(&self) -> Option<i32> {
        self.worker.status
    }

    /// As `Popen.wait`: it looks again after 0.5 ms, then after twice as long, up to 50 ms.
    fn wait_worker<E>(&mut self, seconds: Option<f64>, check: Check<E>) -> Result<(), Stop<E>> {
        let end = seconds.map(|seconds| System.monotonic() + seconds);
        let mut pause: f64 = 0.0005;
        while !self.worker.has_ended() {
            check()?;
            let left = end.map_or(f64::INFINITY, |end| end - System.monotonic());
            if left <= 0.0 {
                break;
            }
            std::thread::sleep(Duration::from_secs_f64(pause.min(left)));
            pause = (pause * 2.0).min(0.05);
        }
        Ok(())
    }

    fn anchor_ended(&mut self) -> bool {
        self.anchor.has_ended()
    }

    fn anchor_is_ready(&self) -> bool {
        anchor_is_ready(&self.job.reaper, self.anchor.pid())
    }

    fn ask_anchor(&mut self) -> Result<(), Raised> {
        // It may have ended, and been reaped, since it was looked at.
        let asked = sys_access::signal_process(self.anchor.pid(), Signal::User1);
        unless_gone(asked, ())
    }

    fn end_anchor<E>(&mut self, _check: Check<E>) -> Result<(), Stop<E>> {
        end_anchor(&mut self.anchor.child);
        Ok(())
    }

    fn collect(&mut self, force_full: bool) {
        self.children.collect(force_full);
    }

    fn end_worker(&mut self) -> Result<(), Raised> {
        Ok(self.worker.kill_group()?)
    }

    fn end_drained_group(&mut self) -> Result<(), Raised> {
        Ok(end_drained_group(
            self.job.reaper.proc_root(),
            &self.job.worker,
        )?)
    }

    fn end_outside_group(&mut self) -> Result<bool, Raised> {
        let started = Instant::now();
        loop {
            let proc_root = self.job.reaper.proc_root();
            let ended = self.job.ownership.end_outside_group(proc_root);
            if ended.map_err(os_error)? {
                return Ok(true);
            }
            if started.elapsed() >= KILL_SETTLE {
                return Ok(false);
            }
            // One that was killed with the group may need a moment to go.
            std::thread::sleep(KILL_POLL);
            self.job.scan();
        }
    }

    fn reap_killed(&mut self) {
        let owned = &self.job.ownership;
        let (baseline, others): (&BTreeSet<i32>, _) = (owned.baseline(), owned.outside_group());
        self.job
            .reaper
            .reap_killed_children(baseline, owned.pgid(), others);
    }
}
