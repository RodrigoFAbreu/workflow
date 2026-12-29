//! The bounded run of a reviewer with real processes: nothing of it is left, whichever way it ends.
//!
//! The kill looks through `/proc` for a tag, so each test runs in a PID namespace of its own
//! (`tests/namespace`).

#![deny(unsafe_code)]

#[macro_use]
mod namespace;

use std::ffi::OsString;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::{Child, ExitCode};
use std::time::{Duration, Instant};

use workflow_controller::review::{
    answered, run_bounded, run_conversation, Bounds, ReviewError, RunResult,
};
use workflow_controller::worker::OWNERSHIP_VAR;
use workflow_core::errors::WorkflowError;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    a_keyboard_interrupt_kills_the_group_before_it_propagates,
    a_detached_descendant_is_killed_and_the_deadline_holds_with_an_inherited_pipe,
    the_child_is_its_own_session_leader_and_gets_the_given_environment_only,
    what_is_left_after_an_ordinary_end_is_killed,
    a_signal_and_a_status_after_the_deadline,
    only_the_processes_of_the_run_are_killed,
    a_run_of_another_job_with_the_same_id_goes_on,
    without_a_tag_no_other_session_is_killed,
    no_number_of_another_namespace_is_killed,
    much_input_and_output_at_once,
    closed_outputs_do_not_end_the_run,
    a_server_keeps_its_input_until_it_answered,
    a_silent_server_ends_at_the_deadline,
    a_program_that_cannot_start,
];

const TAG: &str = "review-run";
const LONG: Duration = Duration::from_secs(20);

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

type Env = std::collections::BTreeMap<OsString, OsString>;

fn env(tag: Option<&str>) -> Env {
    let path = ("PATH".into(), "/usr/bin:/bin".into());
    let tag = tag.map(|tag| (OWNERSHIP_VAR.into(), tag.into()));
    std::iter::once(path).chain(tag).collect()
}

fn command(script: &str) -> Vec<OsString> {
    ["sh", "-c", script].map(OsString::from).into()
}

fn bounds<'a>(env: &'a Env, timeout: Duration, stdin_text: Option<&'a str>) -> Bounds<'a> {
    Bounds {
        cwd: Path::new("/"),
        env,
        timeout,
        stdin_text,
    }
}

fn run(script: &str, tag: Option<&str>, timeout: Duration) -> RunResult {
    let env = env(tag);
    let bounds = bounds(&env, timeout, None);
    run_bounded(&command(script), &bounds, None, &Interrupts::never()).unwrap()
}

/// A script that starts a member of its group and two processes in sessions of their own, one of
/// which holds the outputs, and writes their ids to `file`.
fn family(file: &str, then: &str) -> String {
    format!(
        "sleep 60 >/dev/null 2>&1 & echo $! > {file}.new
         setsid sleep 60 >/dev/null 2>&1 & echo $! >> {file}.new
         setsid sleep 60 & echo $! >> {file}.new
         mv {file}.new {file}; {then}"
    )
}

fn ids(file: &str) -> Vec<i32> {
    until(|| Path::new(file).exists());
    let text = fs::read_to_string(file).unwrap();
    text.lines().map(|line| line.parse().unwrap()).collect()
}

fn a_keyboard_interrupt_kills_the_group_before_it_propagates() {
    let dir = Dir::new();
    let env = env(Some(TAG));
    let bounds = bounds(&env, LONG, Some("text"));
    let never = Interrupts::never();
    for (number, end) in ["interrupt", "error", "panic", "later"]
        .into_iter()
        .enumerate()
    {
        let file = dir.0.join(number.to_string()).display().to_string();
        let mut leader = 0;
        let mut on_spawn = |pid: i32, pgid: i32| {
            assert_eq!(pid, pgid);
            leader = pid;
            assert_eq!(ids(&file).len(), 3);
            match end {
                "interrupt" => Err(ReviewError::Interrupted),
                "error" => Err(WorkflowError::builtin("OSError", "no").into()),
                "panic" => panic!("on purpose"),
                _ => Ok(()),
            }
        };
        let later = Interrupts::at_checks(&[2]);
        let interrupts = if end == "later" { &later } else { &never };
        let script = command(&family(&file, "sleep 60"));
        let started = Instant::now();
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            run_bounded(&script, &bounds, Some(&mut on_spawn), interrupts)
        }));
        match (end, outcome) {
            ("panic", Err(_)) | (_, Ok(Err(ReviewError::Interrupted))) => {}
            ("error", Ok(Err(ReviewError::Raised(error)))) => assert_eq!(error.to_string(), "no"),
            (_, outcome) => panic!("{end}: {outcome:?}"),
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        // Reaped, not only ended.
        assert_eq!(state(leader), None, "{end}");
        for id in ids(&file) {
            until(|| !runs(id));
        }
    }
}

fn a_detached_descendant_is_killed_and_the_deadline_holds_with_an_inherited_pipe() {
    let timeout = Duration::from_millis(500);
    for (redirect, drains) in [("", false), (" >/dev/null 2>&1", false), ("", true)] {
        // After the end of the program the output is read for two seconds at most.
        let script = format!("setsid sleep 60{redirect} & echo $!; sleep 60");
        let started = Instant::now();
        let result = run(&script, (!drains).then_some(TAG), timeout);
        let time = started.elapsed();
        assert!(result.timed_out);
        assert_eq!(result.exit_code, Some(-9));
        let descendant: i32 = String::from_utf8(result.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        if drains {
            assert!(runs(descendant));
            assert!(time >= timeout + Duration::from_secs(2));
        } else {
            until(|| !runs(descendant));
            assert!(time < timeout + Duration::from_secs(1), "{time:?}");
        }
        assert!(time < timeout + Duration::from_secs(5));
        assert_eq!(state(result.pid), None);
    }
}

fn the_child_is_its_own_session_leader_and_gets_the_given_environment_only() {
    // Without close-on-exec, as an earlier program may have left it.
    let zero = fs::File::open("/dev/zero").unwrap();
    workflow_core::sys_access::duplicate_for_exec(&zero).unwrap();
    let env = Env::from([("A".into(), "1".into())]);
    let bounds = bounds(&env, LONG, None);
    let script = "/usr/bin/env; /usr/bin/ps -o sid=,pgid= -p $$; pwd; echo /proc/$$/fd/*; \
                  /usr/bin/readlink /proc/$$/fd/0";
    let program = ["/bin/dash", "-c", script].map(OsString::from);
    let result = run_bounded(&program, &bounds, None, &Interrupts::never()).unwrap();
    assert_eq!(String::from_utf8_lossy(&result.stderr), "");
    let output = String::from_utf8(result.stdout).unwrap();
    let mut lines: Vec<&str> = output.lines().collect();
    // The shell's own.
    lines.retain(|line| !line.starts_with("PWD="));
    let ids: Vec<i32> = lines[1]
        .split_whitespace()
        .map(|id| id.parse().unwrap())
        .collect();
    assert_eq!((lines[0], &ids[..]), ("A=1", &[result.pid; 2][..]));
    assert_eq!((lines[2], lines[4]), ("/", "/dev/null"));
    // The shell reads the folder through a descriptor of its own.
    let names: Vec<&str> = lines[3]
        .split(' ')
        .map(|p| p.rsplit('/').next().unwrap())
        .collect();
    assert!(
        names == ["0", "1", "2"] || names == ["0", "1", "2", "3"],
        "{names:?}"
    );
    assert_eq!(result.pgid, result.pid);
}

fn what_is_left_after_an_ordinary_end_is_killed() {
    let dir = Dir::new();
    let file = dir.0.join("ids").display().to_string();
    // The process that holds the outputs has to let them go for the run to end in time.
    let script = family(&file, "exit 3").replace("setsid sleep 60 &", "setsid sleep 0.3 &");
    let result = run(
        &format!("echo out; echo err >&2; {script}"),
        Some(TAG),
        LONG,
    );
    assert_eq!((result.exit_code, result.timed_out), (Some(3), false));
    assert_eq!(
        (&result.stdout[..], &result.stderr[..]),
        (&b"out\n"[..], &b"err\n"[..])
    );
    assert_eq!(state(result.pid), None);
    for id in ids(&file) {
        until(|| !runs(id));
    }
}

fn a_signal_and_a_status_after_the_deadline() {
    let result = run("kill -TERM $$", None, LONG);
    assert_eq!((result.exit_code, result.timed_out), (Some(-15), false));
    // The leader ended by itself; only its output was held open.
    let result = run(
        "sleep 60 & echo a; exit 4",
        None,
        Duration::from_millis(300),
    );
    assert_eq!((result.exit_code, result.timed_out), (Some(4), true));
    assert_eq!(result.stdout, b"a\n");
}

fn sleeper(tag: Option<&str>) -> Child {
    let mut command = in_session("exec sleep 60");
    command.env_remove(OWNERSHIP_VAR);
    if let Some(tag) = tag {
        command.env(OWNERSHIP_VAR, tag);
    }
    command.spawn().unwrap()
}

/// With the `/proc` of an outer namespace: a number that it shows for a tagged process is that of an
/// unrelated one here.
fn no_number_of_another_namespace_is_killed() {
    if let Some(number) = given_number() {
        let mut unrelated = bystander(number);
        let result = run("exit 3", Some(TAG), LONG);
        assert_eq!((result.exit_code, result.timed_out), (Some(3), false));
        assert!(is_untouched(&mut unrelated));
        return;
    }
    use_up_numbers();
    let mut tagged = sleeper(Some(TAG));
    inside("no_number_of_another_namespace_is_killed", &tagged);
    assert!(is_untouched(&mut tagged));
}

/// Two state folders can hold a job of the same id.
fn a_run_of_another_job_with_the_same_id_goes_on() {
    let (sender, started) = std::sync::mpsc::channel();
    let other = std::thread::spawn(move || {
        let env = env(Some("outer:job1"));
        let bounds = bounds(&env, LONG, None);
        let mut on_spawn = |_: i32, _: i32| {
            sender.send(()).unwrap();
            Ok(())
        };
        let script = command("sleep 2; echo done");
        run_bounded(&script, &bounds, Some(&mut on_spawn), &Interrupts::never()).unwrap()
    });
    started.recv().unwrap();
    let script = format!("printf %s \"${OWNERSHIP_VAR}\"");
    let result = run(&script, Some("outer:job1"), LONG);
    // `resume` finds the processes of a job by its id.
    let tag = String::from_utf8(result.stdout).unwrap();
    let mark = tag.strip_prefix("outer:job1:run-").unwrap();
    assert!(
        mark.len() == 16 && mark.bytes().all(|b| b.is_ascii_hexdigit()),
        "{tag}"
    );
    let other = other.join().unwrap();
    assert_eq!(
        (other.exit_code, &other.stdout[..]),
        (Some(0), &b"done\n"[..])
    );
}

fn only_the_processes_of_the_run_are_killed() {
    let tags = [
        TAG,
        "review-run2",
        "review-ru",
        "outer:review-run",
        "review-run:inner",
        "",
    ];
    let others: Vec<Child> = tags.iter().map(|tag| sleeper(Some(tag))).collect();
    let untagged = sleeper(None);
    for child in others.iter().chain([&untagged]) {
        let name = format!("/proc/{}/comm", id(child));
        until(|| fs::read_to_string(&name).is_ok_and(|name| name == "sleep\n"));
    }
    let script = "setsid sleep 60 >/dev/null 2>&1 & echo $!";
    let result = run(script, Some(TAG), LONG);
    assert_eq!(result.exit_code, Some(0));
    let own = String::from_utf8(result.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    until(|| !runs(own));
    for mut child in others.into_iter().chain([untagged]) {
        assert!(runs(id(&child)) && child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }
}

fn without_a_tag_no_other_session_is_killed() {
    for tag in [None, Some("")] {
        let other = sleeper(Some(""));
        let result = run(
            "setsid sleep 60 >/dev/null 2>&1 & echo $!; sleep 0.3",
            tag,
            LONG,
        );
        let left: i32 = String::from_utf8(result.stdout)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(runs(left) && runs(id(&other)));
        let mut other = other;
        other.kill().unwrap();
        other.wait().unwrap();
    }
}

fn much_input_and_output_at_once() {
    let text = "0123456789abcde\n".repeat(1 << 16);
    let env = env(Some(TAG));
    let bounds = bounds(&env, LONG, Some(&text));
    let script = command("tee /dev/stderr");
    let result = run_bounded(&script, &bounds, None, &Interrupts::never()).unwrap();
    assert_eq!((result.exit_code, result.timed_out), (Some(0), false));
    assert!(result.stdout == text.as_bytes() && result.stderr == text.as_bytes());
    // One that reads nothing.
    let script = command("echo done; exit 2");
    let result = run_bounded(&script, &bounds, None, &Interrupts::never()).unwrap();
    assert_eq!(
        (result.exit_code, &result.stdout[..]),
        (Some(2), &b"done\n"[..])
    );
}

fn closed_outputs_do_not_end_the_run() {
    let started = Instant::now();
    let result = run("exec >&- 2>&-; sleep 0.4; exit 6", Some(TAG), LONG);
    assert_eq!((result.exit_code, result.timed_out), (Some(6), false));
    assert!(started.elapsed() >= Duration::from_millis(400));
    let result = run(
        "exec >&- 2>&-; sleep 60",
        Some(TAG),
        Duration::from_millis(200),
    );
    assert_eq!((result.exit_code, result.timed_out), (Some(-9), true));
}

fn converse(script: &str, timeout: Duration) -> RunResult {
    let env = env(Some(TAG));
    let bounds = bounds(&env, timeout, Some("{\"id\": 1}\n"));
    let mut accepts = |output: &[u8]| answered(output, 2);
    run_conversation(
        &command(script),
        &bounds,
        &mut accepts,
        &Interrupts::never(),
    )
    .unwrap()
}

fn a_server_keeps_its_input_until_it_answered() {
    // It gives up when its input ends before the answer; the answer comes in two parts.
    let script = "read -r one; (timeout 0.4 cat && echo ended early); \
                  echo '{\"id\": 1}'; printf '{\"id\"'; sleep 0.1; echo ': 2}'; cat; echo bye";
    let result = converse(script, LONG);
    assert_eq!((result.exit_code, result.timed_out), (Some(0), false));
    let output = String::from_utf8(result.stdout).unwrap();
    assert_eq!(output, "{\"id\": 1}\n{\"id\": 2}\nbye\n");
    // It closes its outputs without an answer.
    let result = converse("echo no; exec >&- 2>&-; cat; exit 5", LONG);
    assert_eq!(
        (result.exit_code, &result.stdout[..]),
        (Some(5), &b"no\n"[..])
    );
}

fn a_silent_server_ends_at_the_deadline() {
    let started = Instant::now();
    let result = converse("echo '{\"id\": 1}'; sleep 60", Duration::from_secs(1));
    assert!(result.timed_out);
    assert!(started.elapsed() < Duration::from_secs(3));
    assert_eq!(state(result.pid), None);
}

fn a_program_that_cannot_start() {
    let env = env(Some(TAG));
    let failed = |program: &str, cwd: &str| {
        let bounds = Bounds {
            cwd: Path::new(cwd),
            ..bounds(&env, LONG, None)
        };
        let mut on_spawn = |_: i32, _: i32| panic!("nothing was started");
        let command = [OsString::from(program)];
        match run_bounded(&command, &bounds, Some(&mut on_spawn), &Interrupts::never()) {
            Err(ReviewError::Raised(error)) => format!("{}: {error}", error.class_name()),
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(
        failed("/no/such/program", "/"),
        "FileNotFoundError: [Errno 2] No such file or directory: '/no/such/program'"
    );
    assert_eq!(
        failed("sh", "/no/such/folder"),
        "FileNotFoundError: [Errno 2] No such file or directory: PosixPath('/no/such/folder')"
    );
    assert_eq!(
        failed("/etc/passwd", "/"),
        "PermissionError: [Errno 13] Permission denied: '/etc/passwd'"
    );
}
