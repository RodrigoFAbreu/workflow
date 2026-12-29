//! The runner of the tests with real processes and signals, and what they share.
//!
//! The reaping state belongs to the whole process, and a wrong signal can end the user's session.
//! So such a test program is its own runner, as `tests/process.rs` of `workflow-platform` is: every
//! test is a process of its own in a PID namespace of its own, which ends with everything in it.

#![allow(dead_code)] // not every test program uses all of it

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::process::{parent_id, CommandExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use workflow_controller::worker::PROC;
use workflow_core::sys_access::{self, Signal};

/// It only guards against a hang: a busy machine can need many times the usual time.
pub const LIMIT: Duration = Duration::from_secs(120);
/// The limit of the tests with several whole commands, or with a time of the settings that is never below a
/// minute.
const LONG: Duration = Duration::from_secs(180);
const LONG_ONES: [&str; 5] = [
    "the_settings_say_how_long_a_step_and_a_resume_wait_for_what_a_worker_left",
    "a_job_beside_the_proc_of_another_namespace_stays_held_until_its_anchor_has_ended",
    "a_lost_controller_beside_the_proc_of_another_namespace_leaves_the_lock_to_the_anchor",
    "a_reviewer_beside_the_proc_of_another_namespace_can_leave_a_process_and_a_warning_says_so",
    "a_command_of_the_checklist_gets_the_whole_path",
];

pub type Tests = &'static [(&'static str, fn())];

#[macro_export]
macro_rules! tests {
    ($($name:ident),* $(,)?) => { &[$((stringify!($name), $name as fn())),*] };
}

/// The rest of `main`, once the program is no anchor.
pub fn main(tests: Tests) -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["init", name] => init(name),
        ["test", name] => {
            assert_eq!(parent_id(), 1, "not in a namespace of its own");
            let found = tests.iter().find(|(own, _)| *own == name).unwrap();
            found.1();
            ExitCode::SUCCESS
        }
        ["inside", name] => {
            assert_eq!(std::process::id(), 1, "not in a namespace of its own");
            let found = tests.iter().find(|(own, _)| *own == name).unwrap();
            found.1();
            ExitCode::SUCCESS
        }
        _ => run_all(tests, &args),
    }
}

/// The runner. It takes names to filter by, and ignores the options of the usual one.
fn run_all(tests: Tests, args: &[&str]) -> ExitCode {
    let filters: Vec<&&str> = args.iter().filter(|a| !a.starts_with('-')).collect();
    let chosen = tests
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(**f)));
    if args.contains(&"--list") {
        chosen.for_each(|(name, _)| println!("{name}: test"));
        return ExitCode::SUCCESS;
    }
    let own = ["--pid", "--fork", "--mount-proc", "--kill-child"];
    let Some(namespace) = unshare(&own, "[ $$ = 1 ]") else {
        eprintln!("no PID namespace can be made here; these tests must not run without one");
        return ExitCode::FAILURE;
    };
    let mut failed = 0;
    for (name, _) in chosen {
        let started = Instant::now();
        let mut command = Command::new(namespace[0]);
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

/// The command that makes a namespace with the options `own` in which `probe` succeeds; `None` when
/// there is none, and then a test must fail. In CI, where the runner may refuse one to an ordinary
/// user, `sudo` makes it.
pub fn unshare(own: &[&'static str], probe: &str) -> Option<Vec<&'static str>> {
    let user = [&["unshare", "--user", "--map-root-user"], own].concat();
    let sudo = [&["sudo", "-n", "unshare"], own].concat();
    let works = |command: &[&str]| {
        let mut probing = Command::new(command[0]);
        probing.args(&command[1..]).args(["sh", "-c", probe]);
        probing.output().is_ok_and(|out| out.status.success())
    };
    if works(&user) {
        Some(user)
    } else if std::env::var_os("CI").is_some() && works(&sudo) {
        Some(sudo)
    } else {
        None
    }
}

/// The first process of the namespace: when it ends, the kernel kills all the others.
fn init(name: &str) -> ExitCode {
    assert_eq!(std::process::id(), 1, "not in a namespace of its own");
    // Away from the group that cargo and the shell are in.
    sys_access::new_session().unwrap();
    // Whatever started this program may ignore it, and a worker would inherit that.
    sys_access::default_action(Signal::Terminate).unwrap();
    let mut test = Command::new(exe())
        .args(["test", name])
        .process_group(0)
        .spawn()
        .unwrap();
    let limit = if LONG_ONES.contains(&name) {
        LONG
    } else {
        LIMIT
    };
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if let Some(status) = test.try_wait().unwrap() {
            return ExitCode::from(u8::from(!status.success()));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!("still running after {limit:?}");
    test.kill().unwrap();
    test.wait().unwrap();
    ExitCode::FAILURE
}

// ---- helpers ----

pub fn exe() -> PathBuf {
    std::env::current_exe().unwrap()
}

/// A new directory. The namespace shares the file system, so the name has the time too.
pub struct Dir(pub PathBuf);

impl Dir {
    pub fn new() -> Dir {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("wc-c13-{now}"));
        fs::create_dir(&path).unwrap();
        Dir(path)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Wait for a condition that is about to hold; [`LIMIT`] ends a test where it never does.
pub fn until(mut condition: impl FnMut() -> bool) {
    while !condition() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The state letter of a process; `None` when it is gone.
pub fn state(pid: i32) -> Option<char> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat[stat.rfind(')').unwrap() + 2..].chars().next()
}

pub fn runs(pid: i32) -> bool {
    !matches!(state(pid), None | Some('Z' | 'X'))
}

pub fn sh(script: &str) -> Command {
    let mut command = Command::new("sh");
    command.args(["-c", script]).stdin(Stdio::null());
    command
}

/// The same as the leader of a session of its own, with the same id.
pub fn in_session(script: &str) -> Command {
    let mut command = Command::new("setsid");
    command.args(["sh", "-c", script]).stdin(Stdio::null());
    command
}

pub fn id(child: &Child) -> i32 {
    child.id() as i32
}

/// Start `command`, and read the ids that its first line lists.
pub fn listing(mut command: Command) -> (Child, Vec<i32>) {
    let mut child = command.stdout(Stdio::piped()).spawn().unwrap();
    let mut line = String::new();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    out.read_line(&mut line).unwrap();
    let ids = line.split_whitespace().map(|id| id.parse().unwrap());
    (child, ids.collect())
}

/// The number that [`inside`] was given; `None` outside of it.
pub fn given_number() -> Option<i32> {
    let number = std::env::var(GIVEN_NUMBER).ok()?;
    Some(number.parse().unwrap())
}

const GIVEN_NUMBER: &str = "WC_TEST_NUMBER";

/// Run the test `name` once more, in a PID namespace inside this one that keeps this `/proc`.
/// There [`given_number`] is the number that `child` has here, once that runs its `sleep`.
pub fn inside(name: &str, child: &Child) {
    let read = |name| fs::read(format!("/proc/{}/{name}", id(child))).unwrap();
    until(|| read("comm").starts_with(b"sleep") && !read("environ").is_empty());
    let mut command = Command::new("unshare");
    command.args(["--pid", "--fork", "--kill-child"]).arg(exe());
    command.args(["inside", name]);
    let status = command.env(GIVEN_NUMBER, id(child).to_string()).status();
    assert!(status.unwrap().success());
}

/// Use up the numbers below 50, so that those of a namespace inside this one start below the next.
pub fn use_up_numbers() {
    loop {
        let mut child = Command::new("true").spawn().unwrap();
        child.wait().unwrap();
        if id(&child) >= 50 {
            return;
        }
    }
}

/// A process that has the number `wanted` here, and nothing else that is looked for.
pub fn bystander(wanted: i32) -> Child {
    loop {
        let mut child = in_session("exec sleep 60").spawn().unwrap();
        assert!(id(&child) <= wanted, "the number {wanted} is used");
        if id(&child) == wanted {
            return child;
        }
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

/// Nobody killed it. A signal arrives at once, but the end may take a moment.
pub fn is_untouched(child: &mut Child) -> bool {
    std::thread::sleep(Duration::from_millis(200));
    child.try_wait().unwrap().is_none()
}

pub fn proc() -> &'static Path {
    Path::new(PROC)
}
