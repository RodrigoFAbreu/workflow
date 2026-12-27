//! More tests of `workflow_platform::process` with real processes and signals: what a program is
//! given, and how it ends when a Ctrl-C or a timeout comes at a rare moment.
//!
//! As in `tests/process.rs`, every test runs in a PID namespace of its own, whose first process
//! ends it after [`LIMIT`] and takes everything left with it. Nothing runs without one.

#![deny(unsafe_code)]

use std::cell::Cell;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{parent_id, CommandExt};
use std::path::{Path, PathBuf};
use std::process::{self as std_process, ExitCode, Stdio};
use std::rc::Rc;
use std::time::{Duration, Instant};

use workflow_core::sys_access;
use workflow_platform::process::{
    self, signal_group, Command, Error, Input, Interrupted, Interrupts, Place, Signal, StartPart,
    Stop,
};

const LIMIT: Duration = Duration::from_secs(20);
const LONG: Duration = Duration::from_secs(30);
const KILL: Place = Place::OwnSession(Stop::Kill);
const PLACES: [Place; 2] = [Place::TerminalGroup, KILL];

macro_rules! tests {
    ($($name:ident),* $(,)?) => { &[$((stringify!($name), $name as fn())),*] };
}

const TESTS: &[(&str, fn())] = tests![
    the_last_path_is_searched_as_the_program_gets_it,
    a_program_without_input_gets_none_of_ours,
    a_program_in_its_own_session_gets_no_file_that_we_inherited,
    a_program_in_its_own_session_ends_at_the_file_size_limit,
    a_ctrl_c_explains_a_launcher_that_failed,
    only_the_program_itself_ends_in_the_terminals_group,
    what_a_program_leaves_goes_on_unless_asked_for,
    helpers_are_told_to_end_too,
    a_program_that_ended_before_we_looked_was_in_time,
    an_answer_at_the_last_moment_counts,
    after_a_timeout_nobody_gets_more_input,
    others_are_killed_again_after_an_interrupted_drain,
    a_ctrl_c_before_a_request_ends_it,
    a_taken_ctrl_c_leaves_later_waits_asleep,
];

fn main() -> ExitCode {
    process::start_launcher_if_asked();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["init", name] => init(name),
        ["test", name] => {
            assert_eq!(parent_id(), 1, "not in a namespace of its own");
            TESTS.iter().find(|(own, _)| *own == name).unwrap().1();
            ExitCode::SUCCESS
        }
        ["act", name] => act(name),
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
        let mut command = std_process::Command::new(namespace[0]);
        command.args(&namespace[1..]).arg(exe());
        let output = command.args(["init", name]).output().unwrap();
        if output.status.success() {
            println!("test {name} ... ok");
        } else {
            failed += 1;
            println!("test {name} ... FAILED, {}", output.status);
            println!("{}", String::from_utf8_lossy(&output.stdout));
            println!("{}", String::from_utf8_lossy(&output.stderr));
        }
    }
    println!("{failed} failed");
    ExitCode::from(u8::from(failed > 0))
}

/// The command that makes the namespace, in CI with `sudo` where an ordinary user may not.
fn namespace() -> Option<Vec<&'static str>> {
    let new = ["--pid", "--fork", "--mount-proc", "--kill-child"];
    let user = [&["unshare", "--user", "--map-root-user"], &new[..]].concat();
    let sudo = [&["sudo", "-n", "unshare"], &new[..]].concat();
    let works = |command: &[&str]| {
        let mut probe = std_process::Command::new(command[0]);
        probe.args(&command[1..]).args(["sh", "-c", "echo $$"]);
        probe.output().is_ok_and(|out| out.stdout == b"1\n")
    };
    if works(&user) {
        Some(user)
    } else {
        (std::env::var_os("CI").is_some() && works(&sudo)).then_some(sudo)
    }
}

/// The first process of the namespace: when it ends, the kernel kills all the others.
fn init(name: &str) -> ExitCode {
    assert_eq!(std_process::id(), 1, "not in a namespace of its own");
    // Away from the group that cargo and the shell are in.
    sys_access::new_session().unwrap();
    // Whatever started this program may ignore them.
    for signal in [Signal::Interrupt, Signal::Terminate, Signal::FileSize] {
        sys_access::default_action(signal).unwrap();
    }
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
        let path = std::env::temp_dir().join(format!("process-ends-{now}"));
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

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap().trim_end()
}

/// Whether `pid` runs. A zombie does not.
fn runs(pid: i32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let state = stat[stat.rfind(')').unwrap() + 2..].chars().next();
    !matches!(state, Some('Z' | 'X'))
}

/// The line that a program is about to write to a file; [`LIMIT`] ends a test where none comes.
fn line_of(file: &str) -> String {
    loop {
        let read = fs::read_to_string(file).unwrap_or_default();
        if read.ends_with('\n') {
            return read.trim().to_owned();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A helper program in a process group of its own, as a shell starts a command.
struct Act {
    child: std_process::Child,
    lines: BufReader<std_process::ChildStdout>,
}

impl Act {
    fn start(name: &str) -> Act {
        let mut child = std_process::Command::new(exe())
            .args(["act", name])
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

    /// Give it a line, which is also the end of its input.
    fn go_on(&mut self) {
        let mut input = self.child.stdin.take().unwrap();
        input.write_all(b"ours\n").unwrap();
    }

    fn end(mut self) -> String {
        let mut rest = String::new();
        self.lines.read_to_string(&mut rest).unwrap();
        self.child.wait().unwrap();
        rest
    }
}

/// The programs that get the signals or the input.
fn act(name: &str) -> ExitCode {
    let interrupts = Interrupts::install().unwrap();
    let wait_for_a_line = || std::io::stdin().read_line(&mut String::new()).unwrap();
    match name {
        "cat" => {
            for input in [Input::Null, Input::Inherit] {
                for place in PLACES {
                    let cat = Command::new("cat").place(place).input(input.clone());
                    println!("{:?}", text(&cat.run(&interrupts).unwrap().stdout));
                }
            }
        }
        "request" => {
            println!("ready");
            wait_for_a_line();
            let asked = Cell::new(false);
            let answer = interrupts.request(|_| {
                asked.set(true);
                Ok(())
            });
            let interrupted = matches!(answer, Err(Error::Interrupted));
            println!("interrupted {interrupted}, asked {}", asked.get());
        }
        "waits" => {
            println!("ready");
            assert_eq!(interrupts.sleep(LONG), Err(Interrupted));
            interrupts.sleep(Duration::from_secs(1)).unwrap();
            // The 14th and 15th field: hundredths of a second in the program and in the system.
            let stat = fs::read_to_string("/proc/self/stat").unwrap();
            let fields = stat[stat.rfind(')').unwrap()..].split(' ').skip(12).take(2);
            println!("{}", fields.map(|t| t.parse::<u64>().unwrap()).sum::<u64>());
        }
        "file" => {
            println!("{}", fs::read_link("/proc/self/fd/3").unwrap().display());
            let look = sh("readlink /proc/$$/fd/3; true").place(KILL);
            println!("{:?}", text(&look.run(&interrupts).unwrap().stdout));
        }
        "limit" => {
            let status = Command::new("cat").arg("/proc/self/status").place(KILL);
            for status in [
                fs::read_to_string("/proc/self/status").unwrap(),
                text(&status.run(&interrupts).unwrap().stdout).to_owned(),
            ] {
                let line = status.lines().find(|l| l.starts_with("SigIgn")).unwrap();
                let set = line.split_whitespace().last().unwrap();
                let set = u64::from_str_radix(set, 16).unwrap();
                println!("{}", set & 1 << (Signal::FileSize as u32 - 1) != 0);
            }
        }
        _ => panic!("{name}"),
    }
    ExitCode::SUCCESS
}

// ---------------------------------------------------------------------------
// What a program is given
// ---------------------------------------------------------------------------

/// Of a variable that is given twice the program gets the last value.
fn the_last_path_is_searched_as_the_program_gets_it() {
    let dir = Dir::new();
    let paths = ["first", "last"].map(|name| {
        fs::create_dir(dir.0.join(name)).unwrap();
        let tool = dir.file(&format!("{name}/tool"));
        fs::write(&tool, "#!/bin/sh\necho \"$0 $PATH\"\n").unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        dir.file(name)
    });
    for place in PLACES {
        let twice = paths.each_ref().map(|path| ("PATH", path));
        let tool = Command::new("tool").place(place).env(twice);
        let done = tool.run(&Interrupts::never()).unwrap();
        assert_eq!(text(&done.stdout), format!("{0}/tool {0}", paths[1]));
    }
}

fn a_program_without_input_gets_none_of_ours() {
    let mut act = Act::start("cat");
    act.go_on();
    // The first of those with our input reads all of it.
    assert_eq!(act.end(), "\"\"\n\"\"\n\"ours\"\n\"\"\n");
}

/// The first number after the standard streams: a shell gives an open file on under it.
fn a_program_in_its_own_session_gets_no_file_that_we_inherited() {
    let done = std_process::Command::new("sh")
        .args(["-c", "exec 3</dev/zero; exec \"$0\" act file"])
        .arg(exe())
        .output()
        .unwrap();
    assert_eq!(text(&done.stdout), "/dev/zero\n\"\"");
}

/// Python ignores the signal, and gives it its default action back in a child.
fn a_program_in_its_own_session_ends_at_the_file_size_limit() {
    let done = std_process::Command::new("sh")
        .args(["-c", "trap '' XFSZ; exec \"$0\" act limit"])
        .arg(exe())
        .output()
        .unwrap();
    // Ignored by the parent, and not by the program.
    assert_eq!(text(&done.stdout), "true\nfalse");
}

// ---------------------------------------------------------------------------
// How it ends
// ---------------------------------------------------------------------------

/// Until it has its session, the terminal's Ctrl-C ends the launcher too.
fn a_ctrl_c_explains_a_launcher_that_failed() {
    let dir = Dir::new();
    // The launcher finds nowhere to report to.
    let ours = format!("/proc/{}/fd", std_process::id());
    let mount = std_process::Command::new("mount")
        .arg("--bind")
        .args([&dir.0, Path::new(&ours)])
        .status();
    assert!(mount.unwrap().success());
    let program = Command::new("true").place(KILL);
    match program.run(&Interrupts::never()) {
        Err(Error::Start(e)) => assert_eq!(e.part, StartPart::Launcher),
        other => panic!("{other:?}"),
    }
    let interrupted = program.run(&Interrupts::at_checks(&[2]));
    assert!(matches!(interrupted, Err(Error::Interrupted)));
    let unmount = std_process::Command::new("umount").arg(&ours).status();
    assert!(unmount.unwrap().success());
}

/// Also when it made a group of its own.
fn only_the_program_itself_ends_in_the_terminals_group() {
    let script = "sleep 30 >/dev/null 2>&1 & echo $!; exec sleep 30";
    let command = Command::new("setsid").args(["sh", "-c", script]);
    let command = command.timeout(Duration::from_secs(2));
    let done = command.run(&Interrupts::never()).unwrap();
    assert!(done.timed_out);
    let other = text(&done.stdout).parse().unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert!(runs(other));
}

fn what_a_program_leaves_goes_on_unless_asked_for() {
    let grace = Duration::from_secs(1);
    for place in [KILL, Place::OwnSession(Stop::Terminate { grace })] {
        let command = sh("sleep 30 >/dev/null 2>&1 & echo $!").place(place);
        let done = command.run(&Interrupts::never()).unwrap();
        let left = text(&done.stdout).parse().unwrap();
        // A kill needs a moment.
        std::thread::sleep(Duration::from_millis(200));
        assert!(runs(left));
    }
}

fn helpers_are_told_to_end_too() {
    let dir = Dir::new();
    let ready = dir.file("ready");
    let turn = "while :; do sleep 0.02; done";
    // The program ends only after its helper.
    let helper = format!("trap exit TERM; echo ready >{ready}; {turn}");
    let script = format!("trap 'wait; exit 5' TERM; sh -c '{helper}' & {turn}");
    let grace = Duration::from_secs(10);
    let place = Place::OwnSession(Stop::Terminate { grace });
    let child = sh(&script).place(place).spawn(&Interrupts::never());
    line_of(&ready);
    let status = child.unwrap().stop(&Interrupts::never()).unwrap();
    assert_eq!(status.code(), Some(5), "{status}");
}

/// As in Python, which looks at the program before it looks at the clock.
fn a_program_that_ended_before_we_looked_was_in_time() {
    // It stops us, and ends; somebody else wakes us when the time is over.
    let wake = "sleep 2.5; kill -CONT $PPID";
    let script = format!("exec >&- 2>&-; sleep 0.2; ({wake}) & kill -STOP $PPID");
    let command = sh(&script).timeout(Duration::from_secs(1));
    let started = Instant::now();
    let done = command.run(&Interrupts::never()).unwrap();
    assert!(started.elapsed() > Duration::from_secs(2));
    assert!(done.success() && !done.timed_out);
}

/// A program that answered and ended is looked at once more, also when the time is over.
fn an_answer_at_the_last_moment_counts() {
    let time = Duration::from_millis(300);
    let command = sh("echo answer; exit 3").input(Input::Bytes(b"q".to_vec()));
    let never = Interrupts::never();
    let in_time = || {
        let mut accepts = |output: &[u8]| {
            let answered = output == b"answer\n";
            if answered {
                std::thread::sleep(time);
            }
            answered
        };
        let child = command.spawn(&never).unwrap();
        let done = child.finish_conversation(&never, Some(time), &mut accepts);
        let done = done.unwrap();
        !done.timed_out && done.status.code() == Some(3)
    };
    // The look is short: a busy computer may miss one.
    assert!((0..5).any(|_| in_time()));
    // Before that the program has the rest of its time.
    let command = sh("echo answer; cat; sleep 0.5; exit 3").input(Input::Bytes(b"q".to_vec()));
    let child = command.spawn(&never).unwrap();
    let mut accepts = |output: &[u8]| output.starts_with(b"answer\n");
    let done = child.finish_conversation(&never, Some(LONG), &mut accepts);
    assert_eq!(done.unwrap().status.code(), Some(3));
}

fn after_a_timeout_nobody_gets_more_input() {
    let dir = Dir::new();
    let count = dir.file("count");
    // It leaves the group, holds the output, and reads only after the timeout.
    let reader = format!("sleep 4; wc -c <&3 >{count}");
    let script = format!("exec 3<&0; setsid sh -c '{reader}' & exec sleep 30");
    let size = 1 << 20;
    let command = sh(&script)
        .place(KILL)
        .input(Input::Bytes(vec![b'x'; size]));
    let command = command.timeout(Duration::from_secs(2));
    assert!(command.run(&Interrupts::never()).unwrap().timed_out);
    // Only what the pipe held already.
    let count: usize = line_of(&count).parse().unwrap();
    assert!(count > 0 && count < size, "{count}");
}

fn others_are_killed_again_after_an_interrupted_drain() {
    let calls = Rc::new(Cell::new(0));
    let mut child = sh("exec sleep 30")
        .place(KILL)
        .spawn(&Interrupts::never())
        .unwrap();
    let kill = Rc::clone(&calls);
    child.also_kill(move || kill.set(kill.get() + 1));
    // The first check is before the wait, the second one at the start of the drain.
    let interrupts = Interrupts::at_checks(&[2]);
    let done = child.finish(&interrupts, Some(Duration::from_millis(100)));
    assert!(matches!(done, Err(Error::Interrupted)));
    assert_eq!(calls.get(), 2);
}

fn a_ctrl_c_before_a_request_ends_it() {
    let mut act = Act::start("request");
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    act.go_on();
    assert_eq!(act.end(), "interrupted true, asked false\n");
}

fn a_taken_ctrl_c_leaves_later_waits_asleep() {
    let mut act = Act::start("waits");
    assert_eq!(act.line(), "ready");
    act.ctrl_c();
    let used: u32 = act.line().parse().unwrap();
    assert!(used < 20, "{used} hundredths of a second for a sleep");
}
