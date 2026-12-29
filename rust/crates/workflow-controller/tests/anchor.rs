//! The anchor as a real process. Mirrors the tests of `tests/test_worker.py::AnchorTest` that need
//! no launch; the parity cases `c13-anchor-*` compare its checks with Python's.

mod namespace;
mod processes;

use std::ffi::OsStr;
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use processes::{dead, is_zombie, wait_until, Proc, Scratch, LIMIT};
use workflow_controller::anchor;
use workflow_controller::worker::{OWNERSHIP_VAR, PROC};
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access::{pipe, poll, session_of, PollFd};

const PROGRAM: &str = env!("CARGO_BIN_EXE_workflow-controller");
const POLL: f64 = 0.05;

/// A running anchor, and the read end of the stdin it holds.
struct Anchor {
    process: Proc,
    read: File,
}

/// How the anchor gets the write end.
#[derive(Clone, Copy, Debug)]
enum Number {
    /// As its standard output: what `std::process` can pass on.
    Stdout,
    /// As descriptor 7, which a shell passes on.
    Seven,
}

impl Anchor {
    fn start(number: Number, pid: i32, tag: &str, lock: &Path, orphan_seconds: f64) -> Anchor {
        let (read, write) = pipe().unwrap();
        let fd = match number {
            Number::Stdout => 1,
            Number::Seven => 7,
        };
        let words = anchor::command(fd, pid, None, tag, lock, Some(POLL), Some(orphan_seconds));
        let mut command = match number {
            Number::Stdout => Command::new(PROGRAM),
            Number::Seven => {
                let mut shell = Command::new("/bin/sh");
                shell.args(["-c", "exec \"$0\" \"$@\" 7>&1 >/dev/null", PROGRAM]);
                shell
            }
        };
        command.args(&words[1..]).env_clear().current_dir("/");
        command.stdin(Stdio::null()).stderr(Stdio::null());
        let process = Proc(command.stdout(write).spawn().unwrap());
        drop(command); // It holds a copy of the write end.
        let read = read.into();
        Anchor { process, read }
    }

    fn wait_until_ready(&self) {
        wait_until("the SIGUSR1 handler", || {
            signals(self.process.pid(), "SigCgt") & USR1 != 0
        });
        assert_eq!(signals(self.process.pid(), "SigBlk") & USR1, 0);
    }

    fn request(&self) {
        // The child is not reaped, so the id is still its own.
        let pid = self.process.id().to_string();
        let sent = Command::new("kill").args(["-USR1", &pid]).status();
        assert!(sent.unwrap().success());
    }

    fn reads_end(&mut self) -> bool {
        matches!(self.read.read(&mut [0]), Ok(0))
    }

    fn runs(&mut self) -> bool {
        self.process.try_wait().unwrap().is_none()
    }

    #[track_caller]
    fn runs_for(&mut self, time: Duration, why: &str) {
        let started = Instant::now();
        while started.elapsed() < time {
            assert!(self.runs(), "the anchor ended while {why}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[track_caller]
    fn ends_with(&mut self, code: i32) {
        wait_until("the anchor ends", || !self.runs());
        assert_eq!(self.process.wait().unwrap().code(), Some(code));
    }

    fn descriptors(&self) -> Vec<PathBuf> {
        targets(&format!("/proc/{}/fd", self.process.id()))
    }
}

const USR1: u64 = 1 << 9;

/// A signal set of `/proc/<pid>/status`.
fn signals(pid: i32, name: &str) -> u64 {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    status
        .lines()
        .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
        .map_or(0, |set| u64::from_str_radix(set.trim(), 16).unwrap())
}

fn targets(directory: &str) -> Vec<PathBuf> {
    let entries = std::fs::read_dir(directory).unwrap();
    entries
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .collect()
}

fn locked(path: &Path) -> File {
    let lock = File::create(path).unwrap();
    lock.try_lock().unwrap();
    lock
}

fn tag(name: &str) -> String {
    format!("c13-{name}-{}", std::process::id())
}

/// A child that carries `tag` after another one.
fn tagged(program: &[&str], name: &str, tag: &str) -> Proc {
    let mut command = Command::new(program[0]);
    command.args(&program[1..]).arg0(name);
    command.env(OWNERSHIP_VAR, format!("other:{tag}"));
    Proc(command.stdin(Stdio::piped()).spawn().unwrap())
}

#[test]
fn a_request_releases_stdin_and_nothing_else_and_may_be_repeated() {
    for number in [Number::Stdout, Number::Seven] {
        let scratch = Scratch::new();
        let path = scratch.path().join("supervisor.lock");
        let _supervisor = locked(&path);
        let worker = processes::sleeper();
        let mut anchor = Anchor::start(number, worker.pid(), &tag("release"), &path, 0.0);
        anchor.wait_until_ready();
        let pid = anchor.process.pid();
        assert_eq!(session_of(pid).unwrap(), pid, "a session of its own");
        let environ = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
        assert!(environ.is_empty() || matches!(number, Number::Seven)); // The shell adds PWD.
        assert_eq!(
            std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap(),
            Path::new("/")
        );

        let own = format!("/proc/self/fd/{}", anchor.read.as_raw_fd());
        let pipe = std::fs::read_link(own).unwrap();
        assert!(anchor.descriptors().contains(&pipe));
        assert!(!anchor.reads_end());
        // One that it moved is closed, an inherited number gets `/dev/null`.
        let closed = usize::from(matches!(number, Number::Stdout));
        let after = anchor.descriptors().len() - closed;
        anchor.request();
        let mut waited = [PollFd::readable(&anchor.read)];
        poll(&mut waited, Some(LIMIT)).unwrap();
        assert!(anchor.reads_end(), "{number:?}: the worker's input goes on");
        assert!(!anchor.descriptors().contains(&pipe));

        for _ in 0..3 {
            anchor.request();
        }
        anchor.runs_for(Duration::from_millis(300), "the worker runs");
        // At most the check for orphans has a file open for a moment.
        wait_until("the same descriptors", || {
            anchor.descriptors().len() == after
        });
    }
}

#[test]
fn test_an_orphaned_anchor_ends_itself_only_with_nothing_owned_and_no_supervisor() {
    let scratch = Scratch::new();
    let path = scratch.path().join("supervisor.lock");
    let supervisor = locked(&path);
    let tag = tag("orphan");
    let mut anchor = Anchor::start(Number::Stdout, dead(), &tag, &path, 0.5);
    anchor.wait_until_ready();
    anchor.runs_for(Duration::from_millis(1200), "a supervisor was attached");

    let sleeper = tagged(&["sleep", "60"], "sleep", &tag);
    supervisor.unlock().unwrap();
    anchor.runs_for(Duration::from_millis(1200), "a tagged process lived");

    let released = Instant::now();
    drop(sleeper);
    anchor.ends_with(0);
    assert!(released.elapsed() >= Duration::from_millis(450));
    // Its end closes the stdin that nobody asked it to release.
    assert!(anchor.reads_end());
}

#[test]
fn an_anchor_stays_while_its_worker_runs_and_not_for_a_zombie() {
    let scratch = Scratch::new();
    let path = scratch.path().join("no-supervisor.lock");
    let mut worker = processes::sleeper();
    let tag = tag("worker");
    let mut anchor = Anchor::start(Number::Stdout, worker.pid(), &tag, &path, 0.1);
    anchor.wait_until_ready();
    anchor.runs_for(Duration::from_millis(600), "the worker runs");
    worker.kill().unwrap();
    wait_until("a zombie", || is_zombie(worker.pid()));
    anchor.ends_with(0);
}

/// A process of somebody else can have a list with an empty entry.
#[test]
fn no_process_carries_an_empty_tag() {
    let sleeper = tagged(&["sleep", "60"], "sleep", "");
    let environ = Path::new(PROC).join(sleeper.id().to_string());
    wait_until("the environment", || {
        let environ = std::fs::read(environ.join("environ")).unwrap();
        let empty = format!("{OWNERSHIP_VAR}=other:\0");
        environ
            .windows(empty.len())
            .any(|part| part == empty.as_bytes())
    });
    let alive = anchor::tagged_process_alive(Path::new(PROC), true, OsStr::new(""));
    assert!(!alive.unwrap());
}

#[test]
fn test_a_tagged_recognised_daemon_never_keeps_an_orphaned_anchor_alive() {
    let tag = tag("daemon");
    let (proc, tag) = (Path::new(PROC), tag.as_str());
    let gone = PyInt::from_i64(dead().into());
    let scratch = Scratch::new();
    let missing = scratch.path().join("no-supervisor.lock");
    let orphaned = || anchor::orphaned(proc, true, &gone, None, OsStr::new(tag), &missing).unwrap();
    let alive = || anchor::tagged_process_alive(proc, true, OsStr::new(tag)).unwrap();

    // A shell runs under any name, which not every `sleep` does. It reads until its stdin is closed.
    let daemon = tagged(&["sh", "-c", "read -r _"], "gpg-agent", tag);
    let words = || anchor::read_cmdline(proc, &daemon.id().to_string());
    wait_until("the daemon's name", || {
        anchor::daemon_pattern(&words()) == Some("gpg-agent")
    });
    assert!(!alive());
    assert!(orphaned());
    let _sleeper = tagged(&["sleep", "60"], "sleep", tag);
    wait_until("the tagged process", alive);
    assert!(!orphaned());
}

#[test]
fn a_process_whose_name_is_not_utf8_is_seen_like_any_other() {
    let scratch = Scratch::new();
    let (proc, tag) = (scratch.path(), tag("name"));
    let gone = dead();
    let directory = proc.join(gone.to_string());
    std::fs::create_dir_all(&directory).unwrap();
    let numbers = ["1"; 40].join(" ");
    let stat = [b"1 (ab) \xff\xe9) S ", numbers.as_bytes()].concat();
    std::fs::write(directory.join("stat"), stat).unwrap();
    std::fs::write(
        directory.join("environ"),
        format!("{OWNERSHIP_VAR}={tag}\0"),
    )
    .unwrap();
    std::fs::write(directory.join("cmdline"), "x").unwrap();
    let missing = proc.join("no-supervisor.lock");
    let orphaned = |tag: &str| {
        let pid = PyInt::from_i64(gone.into());
        anchor::orphaned(proc, true, &pid, None, OsStr::new(tag), &missing).unwrap()
    };
    assert!(!orphaned("of nobody"), "the worker itself");
    std::fs::rename(&directory, proc.join("2")).unwrap();
    assert!(orphaned("of nobody"));
    assert!(!orphaned(&tag), "a process of the worker");
}

/// The numbers of the worker and of the anchor are in use in the namespace that `/proc` shows.
#[test]
fn numbers_of_another_namespace_name_neither_the_worker_nor_the_anchor() {
    let scratch = Scratch::new();
    let (proc, tag) = (scratch.path(), OsStr::new("job"));
    let missing = proc.join("no-supervisor.lock");
    let show = |pid: i32, environ: &str| {
        let directory = proc.join(pid.to_string());
        std::fs::create_dir_all(&directory).unwrap();
        let stat = format!("{pid} (x) S {}", ["1"; 40].join(" "));
        std::fs::write(directory.join("stat"), stat).unwrap();
        std::fs::write(directory.join("environ"), environ).unwrap();
        std::fs::write(directory.join("cmdline"), "x").unwrap();
    };
    let gone = dead();
    let orphaned = |numbers_own, worker: i32| {
        let worker = PyInt::from_i64(worker.into());
        anchor::orphaned(proc, numbers_own, &worker, None, tag, &missing).unwrap()
    };
    show(gone, "");
    assert!(!orphaned(true, gone) && orphaned(false, gone));

    let mut command = Command::new("sleep");
    let worker = Proc(command.arg("60").process_group(0).spawn().unwrap());
    assert!(orphaned(true, worker.pid()) && !orphaned(false, worker.pid()));
    assert!(!orphaned(false, 1) && !orphaned(false, -1), "any doubt");

    // Somebody with the anchor's own number has the job's tag.
    let own = std::process::id().try_into().unwrap();
    show(own, &format!("{OWNERSHIP_VAR}=job\0"));
    assert!(!orphaned(false, gone));
    let alive = |numbers_own| anchor::tagged_process_alive(proc, numbers_own, tag).unwrap();
    assert!(alive(false) && !alive(true));
}

/// In a new PID namespace that still has the `/proc` of this one.
#[test]
fn an_anchor_beside_the_proc_of_another_namespace_ends_after_the_last_tagged_process() {
    const SCRIPT: &str = r#"
        n=0; while sleep 0 & w=$!; wait $w; [ ! -d /proc/$w ]; do
            n=$((n+1)); [ $n -lt 2000 ] || exit 3
        done
        env "$2" sleep 1.5 & tagged=$!
        "$1" "$3" 1 $w - job "$4" 0.05 0.5 </dev/null & anchor=$!
        sleep 1; kill -0 $anchor || exit 4
        wait $tagged; sleep 0.2; kill -0 $anchor || exit 5
        wait $anchor
    "#;
    let own = ["--pid", "--fork", "--kill-child"];
    let made = namespace::unshare(&own, "[ $$ = 1 ]");
    let made = made.expect("no PID namespace can be made here; this test must not pass without");
    let scratch = Scratch::new();
    let done = Command::new("timeout")
        .arg("30")
        .args(made)
        .args(["sh", "-c", SCRIPT, "sh", PROGRAM])
        .arg(format!("{OWNERSHIP_VAR}=job"))
        .arg(anchor::ANCHOR_ARGUMENT)
        .arg(scratch.path().join("no-supervisor.lock"))
        .output()
        .unwrap();
    // 3: no number in use outside; 4 and 5: it ended too early; 124: it did not end.
    assert_eq!(done.status.code(), Some(0), "{done:?}");
}

#[test]
fn wrong_arguments_end_it_with_an_error() {
    // The group is one that no process can have.
    let good = ["1", "1073741824", "-", "tag", "/nowhere/lock", "0.1", "0.0"];
    for (at, wrong) in [
        (0, "x"),
        (1, "x"),
        (2, "x"),
        (5, "-1.0"),
        (5, "nan"),
        (6, "x"),
    ] {
        let mut args = good;
        args[at] = wrong;
        let mut command = Command::new(PROGRAM);
        command.arg(anchor::ANCHOR_ARGUMENT).args(args);
        let done = command.stdin(Stdio::null()).output().unwrap();
        assert_eq!(done.status.code(), Some(1), "{args:?}");
    }
    let mut command = Command::new(PROGRAM);
    let done = command.args([anchor::ANCHOR_ARGUMENT, "1"]).output();
    assert_eq!(done.unwrap().status.code(), Some(1));
}

#[test]
fn the_command_line_starts_this_program_again() {
    let words = anchor::command(5, 6, None, "t", Path::new("/l"), None, None);
    let expected = ["/proc/self/exe", anchor::ANCHOR_ARGUMENT];
    assert_eq!(words[..2], expected.map(OsStr::new));
    let expected = ["5", "6", "-", "t", "/l", "5.0", "60.0"];
    assert_eq!(words[2..], expected.map(OsStr::new));
}
