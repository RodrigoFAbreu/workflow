//! Tests of `workflow_platform::process` with real processes and signals.
//!
//! A wrong group signal can end the user's session, so every test runs in a PID namespace of
//! its own, and nothing runs when none can be made. This program is therefore its own test
//! runner: it starts `unshare`, whose first process starts the test, ends it after
//! [`LIMIT`], and takes everything left in the namespace with it. The same program is also the
//! launcher and the helper programs (`act`) that receive the signals.

#![deny(unsafe_code)]

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, PipeReader, Read, Write};
use std::net::TcpListener;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{parent_id, CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{self as std_process, ExitCode, Stdio};
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use workflow_core::sys_access;
use workflow_platform::https::{Client, Options, Request};
use workflow_platform::process::{
    self, group_exists, group_of, session_of, signal_group, Command, Error, Finished, Input,
    Interrupted, Interrupts, Place, Signal, StartError, StartPart, Stop, Streams,
};

const LIMIT: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(30);
const KILL: Place = Place::OwnSession(Stop::Kill);
const PLACES: [Place; 2] = [Place::TerminalGroup, KILL];

macro_rules! tests {
    ($($name:ident),* $(,)?) => { &[$((stringify!($name), $name as fn())),*] };
}

const TESTS: &[(&str, fn())] = tests![
    large_output_on_both_streams,
    input_is_written_or_ignored,
    the_environment_and_the_directory,
    a_timeout_keeps_the_output,
    sigterm_comes_first_when_asked,
    a_grandchild_that_holds_the_output,
    a_grandchild_outside_the_group_that_holds_the_output,
    what_is_left_in_the_group,
    a_leader_that_ended_before_the_kill,
    a_dropped_child_is_killed,
    others_are_killed_at_every_end,
    an_input_that_stays_open_until_the_answer,
    a_conversation_that_does_not_end,
    group_ids_that_are_refused,
    programs_that_cannot_start,
    a_session_without_a_free_descriptor,
    a_session_where_proc_shows_other_process_numbers,
    a_session_where_proc_does_not_show_the_process,
    a_program_found_in_the_path,
    a_session_exists_when_spawn_returns,
    nothing_of_the_launcher_leaks,
    a_launcher_without_a_parent,
    a_handed_over_program_leads_its_session_and_has_only_its_descriptors,
    a_handed_over_lock_is_the_same_one,
    a_handed_over_program_that_cannot_start_leaves_nothing,
    a_supervisor_that_dies_during_a_handover,
    an_interrupt_before_the_start,
    an_interrupt_while_it_runs,
    a_second_interrupt_ends_only_the_grace_period,
    ctrl_c_ends_a_sleep,
    ctrl_c_does_not_end_a_system_call,
    an_unhandled_ctrl_c,
    sigint_ignored_at_the_start,
    a_child_that_gets_the_same_ctrl_c,
    a_child_that_ignores_ctrl_c,
    a_second_ctrl_c_in_the_grace_period,
    ctrl_c_while_waiting_for_a_lock,
    a_child_that_ended_first_counts,
    a_handled_ctrl_c_wakes_nobody_later,
    ctrl_c_and_https_requests,
    the_handler_is_installed_once,
];

fn main() -> ExitCode {
    process::start_launcher_if_asked();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["init", name] => init(name),
        ["test", name] => {
            assert_eq!(parent_id(), 1, "not in a namespace of its own");
            let found = TESTS.iter().find(|(own, _)| *own == name).unwrap();
            found.1();
            ExitCode::SUCCESS
        }
        ["act", name, ref rest @ ..] => act(name, rest),
        _ => run_all(&args),
    }
}

/// The runner. It takes names to filter by, and ignores the options of the usual one.
fn run_all(args: &[&str]) -> ExitCode {
    let filters: Vec<&&str> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let chosen = TESTS
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(**f)));
    if args.contains(&"--list") {
        chosen.for_each(|(name, _)| println!("{name}: test"));
        return ExitCode::SUCCESS;
    }
    let Some(namespace) = namespace() else {
        eprintln!("no PID namespace can be made here; the process tests must not run without one");
        return ExitCode::FAILURE;
    };
    let mut failed = 0;
    for (name, _) in chosen {
        let started = Instant::now();
        let mut command = std_process::Command::new(namespace[0]);
        command.args(&namespace[1..]).arg(exe());
        let output = command.args(["init", name]).output().unwrap();
        let time = started.elapsed().as_millis();
        if output.status.success() {
            println!("test {name} ... ok ({time} ms)");
        } else {
            failed += 1;
            println!("test {name} ... FAILED ({time} ms), {}", output.status);
            println!("{}", String::from_utf8_lossy(&output.stdout));
            println!("{}", String::from_utf8_lossy(&output.stderr));
        }
    }
    println!("{failed} failed");
    ExitCode::from(u8::from(failed > 0))
}

/// The command that makes the namespace. In CI, where the runner may refuse one to an ordinary
/// user, `sudo` makes it.
fn namespace() -> Option<&'static [&'static str]> {
    const USER: &[&str] = &[
        "unshare",
        "--user",
        "--map-root-user",
        "--pid",
        "--fork",
        "--mount-proc",
        "--kill-child",
    ];
    const SUDO: &[&str] = &[
        "sudo",
        "-n",
        "unshare",
        "--pid",
        "--fork",
        "--mount-proc",
        "--kill-child",
    ];
    let works = |command: &[&str]| {
        let mut probe = std_process::Command::new(command[0]);
        probe.args(&command[1..]).args(["sh", "-c", "echo $$"]);
        probe.output().is_ok_and(|out| out.stdout == b"1\n")
    };
    if works(USER) {
        Some(USER)
    } else if std::env::var_os("CI").is_some() && works(SUDO) {
        Some(SUDO)
    } else {
        None
    }
}

/// The first process of the namespace: when it ends, the kernel kills all the others.
fn init(name: &str) -> ExitCode {
    assert_eq!(std_process::id(), 1, "not in a namespace of its own");
    // Away from the group that cargo and the shell are in.
    sys_access::new_session().unwrap();
    // Whatever started this program may ignore them.
    sys_access::default_action(Signal::Interrupt).unwrap();
    sys_access::default_action(Signal::Terminate).unwrap();
    let mut test = std_process::Command::new(exe())
        .args(["test", name])
        .process_group(0)
        .spawn()
        .unwrap();
    let end = Instant::now() + LIMIT;
    while Instant::now() < end {
        if let Some(status) = test.try_wait().unwrap() {
            return ExitCode::from(u8::from(!status.success()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("still running after {LIMIT:?}");
    test.kill().unwrap();
    test.wait().unwrap();
    ExitCode::FAILURE
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn exe() -> PathBuf {
    std::env::current_exe().unwrap()
}

/// An empty directory. The namespace shares the file system, so the name has the time too.
struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("process-test-{now}"));
        fs::create_dir(&path).unwrap();
        Dir(path)
    }

    fn file(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sh(script: &str) -> Command {
    Command::new("sh").args(["-c", script])
}

fn run(command: &Command) -> Finished {
    command.run(&Interrupts::never()).unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap().trim_end()
}

fn number(text: &str) -> i32 {
    text.trim().parse().unwrap_or_else(|_| panic!("{text:?}"))
}

/// Whether `pid` runs. A zombie does not.
fn runs(pid: i32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat[stat.rfind(')').unwrap() + 2..].chars().next();
    !matches!(state, Some('Z' | 'X'))
}

/// Wait for a condition that is about to hold; [`LIMIT`] ends a test where it never does.
fn until(mut condition: impl FnMut() -> bool) {
    while !condition() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The line that a program is about to write to a file.
fn line_of(file: &str) -> String {
    let read = || fs::read_to_string(file).unwrap_or_default();
    until(|| read().ends_with('\n'));
    read().trim().to_owned()
}

fn is_interrupted<T>(result: Result<T, Error>) -> bool {
    matches!(result, Err(Error::Interrupted))
}

/// A helper program in a process group of its own, as a shell starts a command.
struct Act {
    child: std_process::Child,
    lines: BufReader<std_process::ChildStdout>,
}

impl Act {
    fn start(args: &[&str]) -> Act {
        let mut command = std_process::Command::new(exe());
        command.arg("act").args(args);
        Act::from(command)
    }

    fn from(mut command: std_process::Command) -> Act {
        let mut child = command
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap());
        Act { child, lines }
    }

    fn line(&mut self) -> String {
        let mut line = String::new();
        self.lines.read_line(&mut line).unwrap();
        line.trim_end().to_owned()
    }

    /// What the terminal does.
    fn ctrl_c(&self) {
        signal_group(self.child.id() as i32, Signal::Interrupt).unwrap();
    }

    fn end(mut self) -> (std_process::ExitStatus, String) {
        let mut rest = String::new();
        self.lines.read_to_string(&mut rest).unwrap();
        (self.child.wait().unwrap(), rest)
    }
}

fn say(line: impl std::fmt::Display) {
    println!("{line}");
}

/// The programs under test for real signals. Each ends as a command would: 130 for a Ctrl-C
/// that it handles.
fn act(name: &str, args: &[&str]) -> ExitCode {
    let interrupts = Interrupts::install().unwrap();
    let outcome: Result<(), Error> = match (name, args) {
        ("sleep", [milliseconds]) => {
            say("ready");
            let time = Duration::from_millis(milliseconds.parse().unwrap());
            interrupts.sleep(time).map_err(Error::from)
        }
        ("read", []) => {
            say("ready");
            // Not `read_exact`, which would call again after EINTR.
            let n = std::io::stdin().lock().read(&mut [0; 8]).unwrap();
            say(format!("read {n}"));
            interrupts.check().map_err(Error::from)
        }
        ("unhandled", []) => {
            say("ready");
            print!("no newline");
            assert_eq!(interrupts.sleep(LONG), Err(Interrupted));
            process::end_unhandled()
        }
        ("hand-over", [lock]) => {
            let (lock, (read, _write)) = (locked(lock), std::io::pipe().unwrap());
            handed(&Command::new("cat"), &read, Some(&lock)).unwrap();
            say("started");
            std_process::exit(0)
        }
        ("child", [place, script]) => {
            let place = match *place {
                "terminal" => Place::TerminalGroup,
                _ => Place::OwnSession(Stop::Terminate { grace: LONG }),
            };
            sh(script).place(place).run(&interrupts).map(|done| {
                say(text(&done.stdout));
            })
        }
        ("lock", [path]) => {
            let file = File::open(path).unwrap();
            say("ready");
            interrupts
                .lock(|| match file.try_lock() {
                    Ok(()) => Ok(Some(())),
                    Err(fs::TryLockError::WouldBlock) => Ok(None),
                    Err(fs::TryLockError::Error(e)) => Err(Error::Os(e)),
                })
                .map(|()| say("locked"))
        }
        ("ended", [script]) => {
            let child = sh(script).spawn(&interrupts).unwrap();
            until(|| !runs(child.pid()));
            say("ready");
            // The end of the line says that the signal was sent.
            std::io::stdin().read_line(&mut String::new()).unwrap();
            child.finish(&interrupts, None).map(|done| {
                say(done.success());
                say(interrupts.check().is_err());
            })
        }
        ("waker", []) => {
            say("ready");
            assert_eq!(interrupts.sleep(LONG), Err(Interrupted));
            let (tell, told) = mpsc::channel();
            let waker = interrupts.on_interrupt(move || tell.send(()).unwrap());
            let waker = waker.unwrap();
            assert!(told.recv_timeout(Duration::from_millis(200)).is_err());
            say("quiet");
            told.recv().unwrap();
            drop(waker);
            interrupts.check().map_err(Error::from)
        }
        ("https", []) => {
            say("ready");
            assert_eq!(interrupts.sleep(LONG), Err(Interrupted));
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", server.local_addr().unwrap());
            std::thread::spawn(move || {
                let (mut peer, _) = server.accept().unwrap();
                let _ = peer.read(&mut [0; 4096]).unwrap();
                let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
                peer.write_all(answer).unwrap();
                let (_silent, _) = server.accept().unwrap();
                say("asked");
                std::thread::sleep(LONG);
            });
            let client = Client::new([]);
            let get = || {
                interrupts.request(|switch| {
                    let options = Options::new(LONG, 1024).interrupt(switch);
                    client
                        .send(&Request::get(&url), &options)?
                        .body_mut()
                        .read_to_vec()
                })
            };
            assert_eq!(get().unwrap().unwrap(), b"hi");
            get().map(|_| ())
        }
        ("sessions", [lock]) => {
            let shown = fs::read_link("/proc/self").ok();
            let shown = shown.map(|link| link.to_str() == Some(&*std_process::id().to_string()));
            say(format!("own number: {shown:?}"));
            match Command::new("echo").arg("ran").place(KILL).run(&interrupts) {
                Ok(done) => say(text(&done.stdout)),
                Err(e) => say(format!("{e}")),
            }
            let (lock, (read, write)) = (locked(lock), std::io::pipe().unwrap());
            drop(write);
            match handed(&Command::new("cat"), &read, Some(&lock)) {
                Ok(mut child) => say(format!("{}", child.wait().unwrap())),
                Err(e) => say(format!("{e}")),
            }
            Ok(())
        }
        ("no-descriptor", []) => {
            let open: Vec<File> = std::iter::from_fn(|| File::open("/dev/null").ok()).collect();
            let started = Command::new("true").place(KILL).spawn(&interrupts);
            drop(open);
            match started {
                Err(Error::Start(e)) => say(format!("{:?} {:?}", e.part, e.error.raw_os_error())),
                other => say(format!("{:?}", other.map(|_| ()))),
            }
            Ok(())
        }
        _ => panic!("{name} {args:?}"),
    };
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(Error::Interrupted) => {
            assert!(interrupts.check().is_ok(), "the Ctrl-C was not taken");
            say("interrupted");
            ExitCode::from(process::EXIT_INTERRUPTED)
        }
        Err(e) => panic!("{e}"),
    }
}

// ---------------------------------------------------------------------------
// Running and ending a child
// ---------------------------------------------------------------------------

fn large_output_on_both_streams() {
    let script = "head -c 3000000 /dev/zero; head -c 3000001 /dev/zero >&2; echo end";
    for place in PLACES {
        let done = run(&sh(script).place(place));
        assert!(done.success());
        assert_eq!((done.stdout.len(), done.stderr.len()), (3000004, 3000001));
    }
}

fn input_is_written_or_ignored() {
    let input = vec![b'x'; 1_000_000];
    for place in PLACES {
        let cat = Command::new("cat").place(place);
        assert_eq!(
            run(&cat.clone().input(Input::Bytes(input.clone()))).stdout,
            input
        );
        assert_eq!(run(&cat).stdout, b"");
        let ignored = Command::new("true").place(place);
        assert!(run(&ignored.input(Input::Bytes(input.clone()))).success());
    }
}

fn the_environment_and_the_directory() {
    let dir = Dir::new();
    let program = dir.file("program");
    fs::write(&program, "#!/bin/sh\npwd\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    for place in PLACES {
        let env = Command::new("env").place(place);
        assert_eq!(
            text(&run(&env.clone().env([("ONLY", "a b")])).stdout),
            "ONLY=a b"
        );
        let ours: Vec<String> = std::env::vars()
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect();
        let theirs = run(&env).stdout;
        assert_eq!(String::from_utf8(theirs).unwrap(), ours.concat());
        // A relative program belongs to the new directory, as in Python.
        let relative = Command::new("./program").place(place).directory(&dir.0);
        let there = fs::canonicalize(&dir.0).unwrap();
        assert_eq!(Path::new(text(&run(&relative).stdout)), there);
    }
}

fn a_timeout_keeps_the_output() {
    for place in PLACES {
        let started = Instant::now();
        let command = sh("echo $$; exec sleep 30").place(place);
        let done = run(&command.timeout(Duration::from_millis(200)));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(done.timed_out && !done.success());
        assert_eq!(done.status.signal(), Some(9));
        assert!(!runs(number(text(&done.stdout))));
    }
}

fn sigterm_comes_first_when_asked() {
    let run = |script, grace| {
        let place = Place::OwnSession(Stop::Terminate { grace });
        let started = Instant::now();
        let done = run(&sh(script).place(place).timeout(Duration::from_millis(200)));
        assert!(done.timed_out);
        (done.status, started.elapsed())
    };
    let obeys = "trap 'exit 5' TERM; while :; do sleep 0.02; done";
    let (status, time) = run(obeys, LONG);
    assert_eq!(status.code(), Some(5));
    assert!(time < Duration::from_secs(2));
    let ignores = "trap '' TERM; while :; do sleep 0.02; done";
    let (status, time) = run(ignores, Duration::from_millis(300));
    assert_eq!(status.signal(), Some(9));
    assert!(time >= Duration::from_millis(500), "{time:?}");
}

fn a_grandchild_that_holds_the_output() {
    let command = sh("sleep 30 & echo $!").place(KILL);
    let started = Instant::now();
    let done = run(&command.timeout(Duration::from_millis(300)));
    assert!(started.elapsed() < Duration::from_secs(2));
    // As in Python: the output was not complete at the deadline.
    assert!(done.timed_out && done.status.success());
    let grandchild = number(text(&done.stdout));
    until(|| !runs(grandchild));
}

fn a_grandchild_outside_the_group_that_holds_the_output() {
    let command = sh("setsid sleep 30 & echo here").place(KILL);
    let started = Instant::now();
    let done = run(&command.timeout(Duration::from_millis(300)));
    let time = started.elapsed();
    assert!(time > Duration::from_secs(2) && time < Duration::from_secs(4));
    assert!(done.timed_out);
    assert_eq!(text(&done.stdout), "here");
}

fn what_is_left_in_the_group() {
    let command = sh("sleep 30 >/dev/null 2>&1 & echo $!").place(KILL);
    let left = number(text(&run(&command).stdout));
    assert!(runs(left));
    let done = run(&command.end_group());
    assert!(done.success());
    let left = number(text(&done.stdout));
    until(|| !runs(left));
}

fn a_leader_that_ended_before_the_kill() {
    let dir = Dir::new();
    let file = dir.file("pid");
    for stop in [Stop::Kill, Stop::Terminate { grace: LONG }] {
        let _ = fs::remove_file(&file);
        let script = format!("sleep 30 & echo $! > {file}; exit 4");
        let never = Interrupts::never();
        let child = sh(&script).place(Place::OwnSession(stop)).spawn(&never);
        let child = child.unwrap();
        let grandchild = number(&line_of(&file));
        until(|| !runs(child.pid()));
        assert!(runs(grandchild));
        assert_eq!(child.stop(&never).unwrap().code(), Some(4));
        until(|| !runs(grandchild));
    }
}

fn others_are_killed_at_every_end() {
    let dir = Dir::new();
    let calls = Rc::new(Cell::new(0));
    // How often the kill was called for a program that ends, or is ended, in this way.
    let count = |script: &str, interrupts: &Interrupts, timeout: Option<Duration>| {
        let file = dir.file("pid");
        let _ = fs::remove_file(&file);
        let script = format!("setsid sleep 30 >/dev/null 2>&1 & echo $! > {file}; {script}");
        let mut child = sh(&script).place(KILL).spawn(&Interrupts::never()).unwrap();
        let (other, leader) = (number(&line_of(&file)), child.pid());
        let calls = Rc::clone(&calls);
        calls.set(0);
        let kill = Rc::clone(&calls);
        child.also_kill(move || {
            // The leader is there, as a zombie, unless this is the second call.
            let first = kill.replace(kill.get() + 1) == 0;
            assert_eq!(Path::new(&format!("/proc/{leader}")).exists(), first);
            let _ = sys_access::signal_process(other, Signal::Kill);
        });
        let done = child.finish(interrupts, timeout);
        until(|| !runs(other));
        (calls.get(), done.map(|done| done.timed_out).ok())
    };
    let never = Interrupts::never();
    assert_eq!(count("exit 3", &never, None), (1, Some(false)));
    let short = Some(Duration::from_millis(100));
    assert_eq!(count("sleep 30", &never, short), (2, Some(true)));
    assert_eq!(
        count("sleep 30", &Interrupts::at_checks(&[1]), None),
        (1, None)
    );

    let mut child = sh("sleep 30").place(KILL).spawn(&never).unwrap();
    let kill = Rc::clone(&calls);
    child.also_kill(move || kill.set(100));
    drop(child);
    assert_eq!(calls.get(), 100);
}

fn conversation(script: &str, input: &[u8], timeout: Duration, until: &[u8]) -> Finished {
    let command = sh(script).place(KILL).input(Input::Bytes(input.to_vec()));
    let child = command.spawn(&Interrupts::never()).unwrap();
    let mut accepts = |output: &[u8]| output.windows(until.len()).any(|part| part == until);
    child
        .finish_conversation(&Interrupts::never(), Some(timeout), &mut accepts)
        .unwrap()
}

fn an_input_that_stays_open_until_the_answer() {
    // `cat` ends with its input, which is after the answer.
    let script =
        "read one; sleep 0.2; printf 'ans'; sleep 0.1; echo wer; echo e >&2; cat; echo end";
    let done = conversation(script, b"q\nrest\n", LONG, b"answer");
    assert!(done.success());
    assert_eq!(done.stdout, b"answer\nrest\nend\n");
    assert_eq!(done.stderr, b"e\n");
    // Both outputs are closed first.
    let done = conversation("exec >&- 2>&-; cat; exit 4", b"q", LONG, b"answer");
    assert_eq!((done.status.code(), done.timed_out), (Some(4), false));
    // More than the pipes hold, in both directions.
    let done = conversation("cat", &[b'x'; 1 << 20], LONG, &[b'x'; 1 << 20]);
    assert_eq!((done.success(), done.stdout.len()), (true, 1 << 20));
    // It ends without reading.
    let done = conversation("exit 5", &[b'x'; 1 << 20], LONG, b"answer");
    assert_eq!(done.status.code(), Some(5));
}

fn a_conversation_that_does_not_end() {
    let time = Duration::from_millis(300);
    // The first output is lost, what comes after the answer is not.
    let done = conversation("echo early; sleep 30", b"q", time, b"answer");
    assert_eq!((done.timed_out, &done.stdout[..]), (true, &b""[..]));
    let script = "echo answer; cat; echo late; sleep 30";
    let done = conversation(script, b"q", time, b"answer");
    assert_eq!((done.timed_out, text(&done.stdout)), (true, "qlate"));
    // It never reads.
    let done = conversation("sleep 30", &[b'x'; 1 << 20], time, b"");
    assert!(done.timed_out);
}

fn a_dropped_child_is_killed() {
    for place in PLACES {
        let command = Command::new("sleep").arg("30").place(place);
        let child = command.spawn(&Interrupts::never()).unwrap();
        let pid = child.pid();
        assert!(runs(pid));
        drop(child);
        assert!(!Path::new(&format!("/proc/{pid}")).exists());
    }
}

fn group_ids_that_are_refused() {
    // Would be hit by a signal to "group 1", and by one to our own group.
    let mut other = std_process::Command::new("sleep");
    let mut other = other.arg("30").process_group(0).spawn().unwrap();
    let mut same = std_process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let own = group_of(0).unwrap();
    for pgid in [1, 0, -1, -(other.id() as i32), i32::MIN, own] {
        for signal in [Signal::Terminate, Signal::Kill] {
            let refused = signal_group(pgid, signal).unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::InvalidInput, "{pgid}");
        }
    }
    std::thread::sleep(Duration::from_millis(100));
    assert!(other.try_wait().unwrap().is_none() && same.try_wait().unwrap().is_none());
    // The same call does reach a group that it may.
    let pgid = other.id() as i32;
    assert!(group_exists(pgid).unwrap());
    signal_group(pgid, Signal::Kill).unwrap();
    assert_eq!(other.wait().unwrap().signal(), Some(9));
    assert!(!group_exists(pgid).unwrap());
    assert_eq!(
        signal_group(pgid, Signal::Kill).unwrap_err().raw_os_error(),
        Some(3)
    );
}

// ---------------------------------------------------------------------------
// Starting a program
// ---------------------------------------------------------------------------

fn programs_that_cannot_start() {
    let dir = Dir::new();
    let file = |name: &str, content: &str, mode| {
        let path = dir.file(name);
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        path
    };
    let plain = file("plain", "#!/bin/sh\n", 0o644);
    let no_header = file("no-header", "echo hi\n", 0o755);
    let no_interpreter = file("no-interpreter", "#!/no/such/shell\n", 0o755);
    let missing = dir.file("missing");
    for place in PLACES {
        let failure = |command: Command| match command.place(place).run(&Interrupts::never()) {
            Err(Error::Start(e)) => (e.part, e.error.raw_os_error()),
            other => panic!("{other:?}"),
        };
        for (program, errno) in [
            (missing.as_str(), 2),
            ("no-such-program-in-the-path", 2),
            (&no_interpreter, 2),
            (&no_header, 8),
            (&plain, 13),
            (dir.0.to_str().unwrap(), 13),
        ] {
            let got = failure(Command::new(program));
            assert_eq!(
                got,
                (StartPart::Program, Some(errno)),
                "{program} {place:?}"
            );
        }
        for (directory, errno) in [(&missing, 2), (&plain, 20)] {
            let got = failure(Command::new("true").directory(directory));
            assert_eq!(got, (StartPart::Directory, Some(errno)));
        }
        for bad in [
            Command::new("a\0b"),
            Command::new("true").arg("\0"),
            Command::new("true").env([("A", "\0")]),
            Command::new("true").env([("A=B", "c")]),
        ] {
            assert_eq!(failure(bad), (StartPart::Program, None));
        }
    }
}

fn a_session_without_a_free_descriptor() {
    let done = run(&sh("ulimit -n 64; exec \"$0\" act no-descriptor").arg(exe()));
    assert_eq!(text(&done.stdout), "Launcher Some(24)");
}

/// `act sessions` in a namespace of `kind`, where `script` starts it.
fn sessions(kind: &str, script: &str) -> String {
    let dir = Dir::new();
    let words = [kind, "--fork", "sh", "-c", script];
    let command = Command::new("unshare").args(words).arg(exe());
    let done = run(&command.arg(dir.file("lock")));
    assert_eq!(text(&done.stderr), "");
    text(&done.stdout).to_owned()
}

/// A new PID namespace that still has the old `/proc`.
fn a_session_where_proc_shows_other_process_numbers() {
    let shown = sessions("--pid", "\"$0\" act sessions \"$1\"; exit $?");
    assert_eq!(shown, "own number: Some(false)\nran\nexit status: 0");
}

fn a_session_where_proc_does_not_show_the_process() {
    let script = "mount -t tmpfs none /proc && \"$0\" act sessions \"$1\"";
    let refused = "the launcher: /proc does not show this process, and a program cannot get a \
                   session of its own without that";
    let shown = sessions("--mount", script);
    assert_eq!(shown, format!("own number: None\n{refused}\n{refused}"));
}

fn a_program_found_in_the_path() {
    let dir = Dir::new();
    for (name, mode) in [("first", 0o644), ("second", 0o755)] {
        fs::create_dir(dir.0.join(name)).unwrap();
        let path = dir.0.join(name).join("tool");
        fs::write(&path, "#!/bin/sh\necho \"$0\"\n").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
    }
    let (first, second) = (dir.file("first"), dir.file("second"));
    for place in PLACES {
        let tool = |path: &str| Command::new("tool").place(place).env([("PATH", path)]);
        let done = run(&tool(&format!("/no/such:{first}:{second}")));
        assert_eq!(text(&done.stdout), format!("{second}/tool"));
        match tool(&format!("{first}:/no/such")).run(&Interrupts::never()) {
            Err(Error::Start(e)) => assert_eq!(e.error.raw_os_error(), Some(13)),
            other => panic!("{other:?}"),
        }
        // The program's own environment decides, not ours, and its name stays as given.
        let name = Command::new("sh").place(place).args(["-c", "echo $0"]);
        assert_eq!(text(&run(&name.env([("A", "b")])).stdout), "sh");
    }
}

fn a_session_exists_when_spawn_returns() {
    for _ in 0..20 {
        let command = sh("echo $$; exec sleep 30").place(KILL);
        let never = Interrupts::never();
        let child = command.spawn(&never).unwrap();
        let pid = child.pid();
        assert_eq!(session_of(pid).unwrap(), pid);
        assert_eq!(group_of(pid).unwrap(), pid);
        let done = child
            .finish(&never, Some(Duration::from_millis(50)))
            .unwrap();
        assert_eq!(number(text(&done.stdout)), pid);
    }
    let own = Command::new("true").spawn(&Interrupts::never()).unwrap();
    assert_eq!(group_of(own.pid()).unwrap(), group_of(0).unwrap());
}

fn nothing_of_the_launcher_leaks() {
    let interrupts = Interrupts::install().unwrap();
    // The shell's own look at the directory is descriptor 3.
    let script = "echo /proc/$$/fd/*; tr '\\0' ' ' < /proc/$$/cmdline; echo; env -0 | wc -c";
    for place in PLACES {
        if place == KILL {
            // What an earlier program left us, without close-on-exec, does not get there either.
            sys_access::duplicate_for_exec(&File::open("/dev/zero").unwrap()).unwrap();
        }
        let command = sh(script).place(place).env([("PATH", "/usr/bin:/bin")]);
        let child = command.spawn(&interrupts).unwrap();
        let pid = child.pid();
        let done = child.finish(&interrupts, None).unwrap();
        let output = text(&done.stdout).to_owned();
        let lines: Vec<&str> = output.lines().collect();
        let fds: Vec<i32> = lines[0]
            .split(' ')
            .map(|path| number(path.rsplit('/').next().unwrap()))
            .collect();
        assert!(fds == [0, 1, 2] || fds == [0, 1, 2, 3], "{pid}: {fds:?}");
        assert!(lines[1].starts_with("sh -c echo"), "{}", lines[1]);

        let env = run(&Command::new("env").place(place).env([("A", "b")]));
        assert_eq!(env.stdout, b"A=b\n");

        // Neither our SIGINT handler nor Rust's ignored SIGPIPE.
        let status = run(&Command::new("cat").arg("/proc/self/status").place(place));
        let ours = fs::read_to_string("/proc/self/status").unwrap();
        let [ignored, blocked, caught] = ["SigIgn", "SigBlk", "SigCgt"].map(|name| {
            assert!(signals(&ours, "SigCgt") & bit(Signal::Interrupt) != 0);
            signals(text(&status.stdout), name)
        });
        let reset = [Signal::Interrupt, Signal::Pipe, Signal::FileSize].map(bit);
        assert_eq!(ignored & (reset[0] | reset[1] | reset[2]), 0, "{ignored:x}");
        assert_eq!(blocked, signals(&ours, "SigBlk"));
        assert_eq!(caught, 0);
    }
}

/// A set of signals in `/proc/<pid>/status`.
fn signals(status: &str, name: &str) -> u64 {
    let line = status.lines().find(|line| line.starts_with(name)).unwrap();
    u64::from_str_radix(line.split_whitespace().last().unwrap(), 16).unwrap()
}

fn bit(signal: Signal) -> u64 {
    1 << (signal as u32 - 1)
}

fn a_launcher_without_a_parent() {
    let mut command = std_process::Command::new(exe());
    command.args([process::LAUNCHER_ARGUMENT, "/no/such/report", "echo", "ran"]);
    let done = command.output().unwrap();
    assert_eq!((done.status.code(), done.stdout), (Some(127), vec![]));
}

// ---------------------------------------------------------------------------
// Programs that are handed over
// ---------------------------------------------------------------------------

fn locked(path: &str) -> File {
    let lock = File::create(path).unwrap();
    lock.try_lock().unwrap();
    lock
}

/// Whether somebody could take the lock now.
fn is_free(path: &str) -> bool {
    File::open(path).unwrap().try_lock().is_ok()
}

fn handed(
    command: &Command,
    input: &PipeReader,
    lock: Option<&File>,
) -> Result<std_process::Child, StartError> {
    command.hand_over(Streams {
        input: input.as_fd(),
        lock: lock.map(File::as_fd),
        output: Stdio::null(),
        errors: Stdio::null(),
    })
}

/// What a process has open, by number.
fn open_files(pid: i32) -> Vec<(i32, String)> {
    let entries = fs::read_dir(format!("/proc/{pid}/fd")).unwrap();
    let paths = entries.map(|entry| entry.unwrap().path());
    let mut files: Vec<_> = paths
        .filter_map(|path| {
            // One that it closed meanwhile is not open.
            let target = fs::read_link(&path).ok()?;
            let name = path.file_name().unwrap().to_str().unwrap();
            Some((number(name), target.to_str().unwrap().to_owned()))
        })
        .collect();
    files.sort();
    files
}

fn a_handed_over_program_leads_its_session_and_has_only_its_descriptors() {
    let dir = Dir::new();
    let path = dir.file("lock");
    let lock = locked(&path);
    // What an earlier program left us, without close-on-exec.
    let leaked = sys_access::duplicate_for_exec(&File::open("/dev/zero").unwrap()).unwrap();
    let theirs = |pid: i32| {
        let command = fs::read(format!("/proc/{pid}/cmdline")).unwrap();
        assert_eq!(command, b"cat\0");
        assert_eq!(
            (session_of(pid).unwrap(), group_of(pid).unwrap()),
            (pid, pid)
        );
        open_files(pid)
    };
    let flags = |fd: i32| {
        let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
        let line = info.lines().find(|line| line.starts_with("flags:"));
        i32::from_str_radix(line.unwrap().split_whitespace().last().unwrap(), 8).unwrap()
    };
    const CLOSE_ON_EXEC: i32 = 0o2_000_000;
    for passed in [None, Some(&lock)] {
        let (read, write) = std::io::pipe().unwrap();
        let pipe = format!("/proc/self/fd/{}", read.as_raw_fd());
        let pipe = fs::read_link(pipe).unwrap().to_str().unwrap().to_owned();
        let mut child = handed(&Command::new("cat"), &read, passed).unwrap();
        let null = || "/dev/null".to_owned();
        let mut expected = vec![(0, pipe), (1, null()), (2, null())];
        // At its start the loader still has a library open.
        let end = Instant::now() + Duration::from_secs(5);
        let mut files = theirs(child.id() as i32);
        while files.len() > 3 + usize::from(passed.is_some()) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
            files = theirs(child.id() as i32);
        }
        if passed.is_some() {
            // The first number that the launcher found free.
            expected.push((files[3].0, path.clone()));
        }
        assert_eq!(files, expected);
        // Only here did the program lose the flag of a descriptor.
        assert_ne!(flags(lock.as_raw_fd()) & CLOSE_ON_EXEC, 0);
        assert_eq!(flags(leaked) & CLOSE_ON_EXEC, 0);

        // Its input ends with the last writer.
        drop(read);
        std::thread::sleep(Duration::from_millis(50));
        assert!(child.try_wait().unwrap().is_none());
        drop(write);
        assert!(child.wait().unwrap().success());
    }
}

fn a_handed_over_lock_is_the_same_one() {
    let dir = Dir::new();
    let path = dir.file("lock");
    let pids = dir.file("pids");
    let lock = locked(&path);
    let (read, write) = std::io::pipe().unwrap();
    // The lock outlives us and the program itself, and ends with its last child.
    let script = format!("sleep 30 & echo $! > {pids}; read line");
    let mut child = handed(&sh(&script), &read, Some(&lock)).unwrap();
    drop((lock, read));
    let grandchild = number(&line_of(&pids));
    assert!(!is_free(&path));
    drop(write);
    child.wait().unwrap();
    assert!(!is_free(&path));
    sys_access::signal_process(grandchild, Signal::Kill).unwrap();
    until(|| is_free(&path));
}

fn a_handed_over_program_that_cannot_start_leaves_nothing() {
    let dir = Dir::new();
    let path = dir.file("lock");
    let plain = dir.file("plain");
    fs::write(&plain, "x").unwrap();
    let missing = dir.file("missing");
    let lock = locked(&path);
    let (read, _write) = std::io::pipe().unwrap();
    let cases = [
        (Command::new(&missing), StartPart::Program, Some(2)),
        (Command::new("no-such-program"), StartPart::Program, Some(2)),
        (Command::new(&plain), StartPart::Program, Some(13)),
        (
            Command::new("cat").directory(&missing),
            StartPart::Directory,
            Some(2),
        ),
        (
            Command::new("cat").directory(&plain),
            StartPart::Directory,
            Some(20),
        ),
        (Command::new("cat").arg("\0"), StartPart::Program, None),
    ];
    for passed in [None, Some(&lock)] {
        for (command, part, errno) in &cases {
            let e = handed(command, &read, passed).unwrap_err();
            assert_eq!(
                (e.part, e.error.raw_os_error()),
                (*part, *errno),
                "{command:?}"
            );
        }
    }
    // A failure of the launcher: its input is no longer there when it opens it.
    let mut launcher = std_process::Command::new(exe());
    let (report, for_launcher) = std::io::pipe().unwrap();
    let for_launcher = format!(
        "/proc/{}/fd/{}",
        std_process::id(),
        for_launcher.as_raw_fd()
    );
    launcher.args(["--internal-hand-over-in-new-session", &for_launcher]);
    launcher.args([&missing, "touch", &missing]);
    launcher.stdin(lock.try_clone().unwrap());
    assert_eq!(launcher.status().unwrap().code(), Some(127));
    drop(report);
    assert!(!Path::new(&missing).exists());
    // No child is left that could hold it.
    drop((lock, launcher));
    assert!(is_free(&path));
    let children = format!("/proc/self/task/{}/children", std_process::id());
    assert_eq!(fs::read_to_string(children).unwrap(), "");
}

/// It ends before the launcher reports, or right after. Either way nobody writes to the program,
/// and the lock does not stay behind.
fn a_supervisor_that_dies_during_a_handover() {
    let dir = Dir::new();
    let (path, ran) = (dir.file("lock"), dir.file("ran"));
    // Nobody reads the report any more.
    let lock = locked(&path);
    let (report, writer) = std::io::pipe().unwrap();
    let (read, _write) = std::io::pipe().unwrap();
    let ours = |fd: i32| format!("/proc/{}/fd/{fd}", std_process::id());
    let mut launcher = std_process::Command::new(exe());
    launcher.args([
        "--internal-hand-over-in-new-session",
        &ours(writer.as_raw_fd()),
    ]);
    launcher.args([&ours(read.as_raw_fd()), "touch", &ran]);
    drop(report);
    let status = launcher.stdin(lock.try_clone().unwrap()).status().unwrap();
    assert_eq!(status.code(), Some(127));
    assert!(!Path::new(&ran).exists());
    drop((lock, launcher));
    assert!(is_free(&path));

    let (status, said) = Act::start(&["hand-over", &path]).end();
    assert_eq!((status.code(), &*said), (Some(0), "started\n"));
    until(|| is_free(&path));
}

// ---------------------------------------------------------------------------
// Interrupts at chosen checks
// ---------------------------------------------------------------------------

fn an_interrupt_before_the_start() {
    let dir = Dir::new();
    let file = dir.file("started");
    for place in PLACES {
        let command = Command::new("touch").arg(&file).place(place);
        assert!(is_interrupted(command.run(&Interrupts::at_checks(&[1]))));
        assert!(!Path::new(&file).exists());
    }
}

fn an_interrupt_while_it_runs() {
    let dir = Dir::new();
    let file = dir.file("pid");
    let script = format!("sleep 30 & echo $! > {file}; wait");
    for place in PLACES {
        let _ = fs::remove_file(&file);
        let interrupts = Interrupts::at_checks(&[2]);
        let child = sh(&script).place(place).spawn(&interrupts).unwrap();
        let (pid, grandchild) = (child.pid(), number(&line_of(&file)));
        let started = Instant::now();
        assert!(is_interrupted(child.finish(&interrupts, None)));
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!runs(pid));
        if place == KILL {
            until(|| !runs(grandchild));
        } else {
            assert!(started.elapsed() >= Duration::from_millis(250));
        }
    }
}

fn a_second_interrupt_ends_only_the_grace_period() {
    let place = Place::OwnSession(Stop::Terminate { grace: LONG });
    let dir = Dir::new();
    let file = dir.file("ready");
    let script = format!("trap '' TERM; echo > {file}; while :; do sleep 0.02; done");
    let command = sh(&script).place(place);
    let attempt = |checks: &[u32], stop: bool| {
        let _ = fs::remove_file(&file);
        let interrupts = Interrupts::at_checks(checks);
        let child = command.spawn(&interrupts).unwrap();
        let pid = child.pid();
        line_of(&file);
        let started = Instant::now();
        let interrupted = if stop {
            is_interrupted(child.stop(&interrupts))
        } else {
            is_interrupted(child.finish(&interrupts, None))
        };
        assert!(interrupted);
        assert!(started.elapsed() < Duration::from_secs(1));
        assert!(!runs(pid));
    };
    attempt(&[2, 3], false);
    attempt(&[2], true);
}

// ---------------------------------------------------------------------------
// Real signals
// ---------------------------------------------------------------------------

fn assert_handled(act: Act) {
    let (status, output) = act.end();
    assert_eq!(
        (status.code(), output.as_str()),
        (Some(130), "interrupted\n")
    );
}

fn ctrl_c_ends_a_sleep() {
    let started = Instant::now();
    let mut act = Act::start(&["sleep", "30000"]);
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    assert_handled(act);
    assert!(started.elapsed() < Duration::from_secs(2));
}

fn ctrl_c_does_not_end_a_system_call() {
    let mut act = Act::start(&["read"]);
    assert_eq!(act.line(), "ready");
    std::thread::sleep(Duration::from_millis(100));
    act.ctrl_c();
    std::thread::sleep(Duration::from_millis(100));
    act.child.stdin.take().unwrap().write_all(b"abc").unwrap();
    assert_eq!(act.line(), "read 3");
    assert_handled(act);
}

fn an_unhandled_ctrl_c() {
    let mut act = Act::start(&["unhandled"]);
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    let (status, output) = act.end();
    assert_eq!(status.signal(), Some(2));
    assert_eq!(output, "no newline");
}

fn sigint_ignored_at_the_start() {
    let background = |args: &[&str]| {
        let mut command = std_process::Command::new("sh");
        command.args(["-c", "trap '' INT; exec \"$0\" \"$@\""]);
        command.arg(exe()).arg("act").args(args);
        Act::from(command)
    };
    let mut act = background(&["sleep", "300"]);
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    let (status, output) = act.end();
    assert_eq!((status.code(), output.as_str()), (Some(0), ""));
    for place in ["terminal", "session"] {
        let act = background(&["child", place, "exec grep SigIgn /proc/self/status"]);
        let (_, output) = act.end();
        let ignored = signals(&output, "SigIgn");
        assert_ne!(ignored & bit(Signal::Interrupt), 0, "{place}");
        assert_eq!(ignored & bit(Signal::Pipe), 0, "{place}");
    }
}

fn a_child_that_gets_the_same_ctrl_c() {
    let dir = Dir::new();
    let file = dir.file("pid");
    // Killed by the signal, or ending with a failure of its own because of it.
    for script in [
        format!("echo $$ > {file}; exec sleep 30"),
        format!("trap 'exit 3' INT; echo $$ > {file}; while :; do sleep 0.02; done"),
    ] {
        let _ = fs::remove_file(&file);
        let act = Act::start(&["child", "terminal", &script]);
        let pid = number(&line_of(&file));
        act.ctrl_c();
        assert_handled(act);
        assert!(!runs(pid));
    }
}

fn a_child_that_ignores_ctrl_c() {
    let dir = Dir::new();
    let file = dir.file("pid");
    let script = format!("trap '' INT; echo $$ > {file}; exec sleep 30");
    let act = Act::start(&["child", "terminal", &script]);
    let pid = number(&line_of(&file));
    let started = Instant::now();
    act.ctrl_c();
    assert_handled(act);
    let time = started.elapsed();
    assert!(time >= Duration::from_millis(250) && time < Duration::from_secs(2));
    assert!(!runs(pid));
}

fn a_second_ctrl_c_in_the_grace_period() {
    let dir = Dir::new();
    let (pids, term) = (dir.file("pid"), dir.file("term"));
    let script =
        format!("trap 'echo got > {term}' TERM; echo $$ > {pids}; while :; do sleep 0.02; done");
    let act = Act::start(&["child", "session", &script]);
    let pid = number(&line_of(&pids));
    act.ctrl_c();
    // The script got SIGTERM, not the terminal's SIGINT, and goes on.
    assert_eq!(line_of(&term), "got");
    std::thread::sleep(Duration::from_millis(100));
    assert!(runs(pid));
    let started = Instant::now();
    act.ctrl_c();
    assert_handled(act);
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(!runs(pid));
}

fn ctrl_c_while_waiting_for_a_lock() {
    let dir = Dir::new();
    let path = dir.file("lock");
    let file = File::create(&path).unwrap();
    file.lock().unwrap();
    let mut act = Act::start(&["lock", &path]);
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    assert_handled(act);

    let mut act = Act::start(&["lock", &path]);
    assert_eq!(act.line(), "ready");
    std::thread::sleep(Duration::from_millis(100));
    file.unlock().unwrap();
    let (status, output) = act.end();
    assert_eq!((status.code(), output.as_str()), (Some(0), "locked\n"));
}

fn a_child_that_ended_first_counts() {
    let ended = |script: &str| {
        let mut act = Act::start(&["ended", script]);
        assert_eq!(act.line(), "ready");
        act.ctrl_c();
        act.child.stdin.take().unwrap().write_all(b"\n").unwrap();
        act.end().1
    };
    // A success is taken, and the next check sees the Ctrl-C.
    assert_eq!(ended("exit 0"), "true\ntrue\n");
    // A failure in the terminal's group is put down to the Ctrl-C.
    assert_eq!(ended("exit 1"), "interrupted\n");
}

fn a_handled_ctrl_c_wakes_nobody_later() {
    let mut act = Act::start(&["waker"]);
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    assert_eq!(act.line(), "quiet");
    act.ctrl_c();
    assert_handled(act);
}

fn ctrl_c_and_https_requests() {
    let mut act = Act::start(&["https"]);
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    // The first request succeeded and the second one has no answer.
    assert_eq!(act.line(), "asked");
    act.ctrl_c();
    assert_handled(act);
}

fn the_handler_is_installed_once() {
    let first = Interrupts::install().unwrap();
    assert!(first.check().is_ok());
    let second = Interrupts::install().map(|_| ()).unwrap_err();
    assert_eq!(second.kind(), std::io::ErrorKind::AlreadyExists);
}
