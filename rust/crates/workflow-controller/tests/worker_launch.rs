//! Real launches: how a worker and its anchor start, what they get, how they end, and how another
//! Controller goes on with them. A test with a `test_` name mirrors the Python test of that name.
//! `tests/worker_supervision.rs` has what happens in between.
//!
//! This program is the launcher, the anchor, the earlier Controller and the runner too.

#[macro_use]
mod namespace;
mod fake_worker;

use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use workflow_controller::anchor;
use workflow_controller::pynum::Num;
use workflow_controller::value::{loads, Value};
use workflow_controller::worker::{
    catches_sigusr1, launch, reaper, scan_recorded_owned_processes, Launch, Supervised, Timing,
    WorkerResult, AMBIGUOUS, FAILURE, INTERRUPTED, OWNERSHIP_VAR, SUCCESS, USER_ONLY_COMMANDS,
};
use workflow_core::sys_access::{self, child_subreaper, group_of, session_of, Signal};
use workflow_platform::process::start_launcher_if_asked;

use fake_worker::*;
use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    test_success_result_classifies_success_with_fields_extracted,
    test_nonzero_exit_classifies_failure,
    test_exit_zero_with_is_error_true_classifies_failure,
    test_non_json_stdout_on_exit_zero_classifies_ambiguous,
    test_a_result_missing_session_id_classifies_ambiguous,
    test_json_array_classifies_ambiguous,
    test_two_json_documents_on_one_line_classify_ambiguous,
    test_hanging_worker_with_short_timeout_classifies_interrupted_and_reaps_group,
    test_sigterm_ed_worker_classifies_interrupted,
    test_launch_starts_no_process_for_any_spelling,
    test_cwd_is_the_target_repository,
    test_stdin_carries_exactly_the_task_line_then_eof_only_at_ending,
    test_environment_carries_no_pythonpath,
    a_worker_gets_the_git_variables_that_name_no_repository,
    the_worker_gets_the_whole_command_line,
    test_nonexistent_claude_bin_raises_worker_launch_error,
    a_worker_that_is_named_is_not_one_of_the_repository,
    a_worker_that_never_reads_a_long_task_does_not_hold_the_launch,
    what_popen_says_about_a_worker_that_cannot_start,
    test_an_unopenable_stream_file_is_worker_launch_error_with_no_worker,
    test_on_spawn_receives_the_worker_process_before_the_wait,
    the_worker_has_its_streams_and_the_lock_and_nothing_else,
    test_on_spawn_oserror_propagates_unchanged_after_the_group_is_killed_and_reaped,
    test_on_spawn_keyboard_interrupt_propagates_unchanged_after_the_group_is_killed_and_reaped,
    test_on_spawn_failure_kills_the_whole_group_including_a_descendant,
    a_callback_that_panics_leaves_nothing_behind,
    a_failed_state_change_ends_everything,
    test_timeout_none_waits_for_a_worker_silent_longer_than_any_former_default,
    test_control_the_same_silent_worker_under_the_former_limit_is_interrupted,
    test_bytes_reach_stdout_path_while_the_worker_is_still_running,
    test_stderr_reaches_stderr_path,
    test_a_same_group_descendant_holding_stdout_is_waited_for,
    test_a_same_group_descendant_that_closed_its_streams_is_still_waited_for,
    test_a_setsid_descendant_is_owned_and_waited_for,
    test_with_no_descendant_on_group_drain_is_never_called,
    test_a_timeout_during_the_drain_kills_the_group_without_getpgid,
    test_on_group_drain_raising_ends_the_group_and_propagates,
    test_the_anchor_holds_the_pipe_and_the_lock_and_releases_only_stdin_at_ending,
    test_after_a_timeout_the_anchor_is_neither_alive_nor_a_zombie,
    test_the_anchor_environment_is_empty_under_an_inherited_ownership_tag,
    an_interrupt_before_the_anchor_ends_the_worker,
    an_interrupt_ends_nothing_and_another_controller_goes_on,
    a_worker_outlives_its_controller_and_is_picked_up,
    a_detached_job_is_drained_by_another_controller,
    a_process_that_cannot_be_ended_from_here_keeps_the_job,
    a_reattached_worker_is_never_ended,
];

fn main() -> ExitCode {
    start_launcher_if_asked();
    anchor::start_if_asked();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "controller") {
        return earlier_controller(Path::new(&args[2]));
    }
    if args.get(1).is_some_and(|arg| arg == "by-name") {
        return launched_by_name(Path::new(&args[2]));
    }
    namespace::main(TESTS)
}

/// Launches `claude` for the folder `repo` of `dir`, and writes the message when that is refused.
fn launched_by_name(dir: &Path) -> ExitCode {
    let path = |name: &str| dir.join(name);
    let (repo, stdout, stderr) = (path("repo"), path("stdout"), path("stderr"));
    let launch = Launch::new("the task", &repo, "auto", &stdout, &stderr);
    if let Err(Fail::Raised(error)) =
        workflow_controller::worker::launch(&launch, &mut Seen::default())
    {
        fs::write(path("said"), error.to_string()).unwrap();
    }
    ExitCode::SUCCESS
}

/// The worker has the whole `PATH`, but the program itself is looked up outside the repository.
fn a_worker_that_is_named_is_not_one_of_the_repository() {
    let job = Job::new("");
    fs::create_dir_all(job.path("repo/.git")).unwrap();
    let inside = job.path("repo/bin");
    let outside = job.path("out");
    for (folder, name) in [(&inside, "inside"), (&outside, "outside")] {
        fs::create_dir(folder).unwrap();
        let text = format!("#!/bin/sh\necho {name} \"$PATH\" >> ../started\n");
        fs::write(folder.join("claude"), text).unwrap();
        let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
        fs::set_permissions(folder.join("claude"), mode).unwrap();
    }
    let own = "/usr/bin:/bin";
    let start = |path: &str| {
        for name in ["stdout", "stderr"] {
            fs::write(job.path(name), "").unwrap();
        }
        let mut command = Command::new(exe());
        command.arg("by-name").arg(&job.dir.0).env("PATH", path);
        assert!(command.status().unwrap().success());
    };
    let (inside, outside) = (inside.display(), outside.display());
    let path = format!("{inside}:{outside}:{own}");
    start(&path);
    assert_eq!(job.text("started"), format!("outside {path}"));
    fs::remove_file(job.path("started")).unwrap();
    start(&format!("{inside}:{own}"));
    assert!(!job.has("started"));
    let said = job.text("said");
    let expected = format!(
        "could not launch the Claude worker ('claude'): it was not found on PATH ({inside}/claude is not \
         used: it lies in the repository, or its PATH entry is not absolute)"
    );
    assert!(said.contains(&expected), "{said}");
}

/// Neither the worker nor the anchor of `seen` is left, not even as a zombie.
#[track_caller]
fn assert_nothing_is_left(seen: &Seen<'_>) {
    let spawn = seen.spawn.as_ref().unwrap();
    for process in [&spawn.worker, &spawn.anchor] {
        assert_eq!(state(process.pid), None, "{}", process.pid);
    }
    assert_eq!(
        group_of(spawn.worker.pid).unwrap_err().raw_os_error(),
        Some(3)
    );
    assert_no_children();
}

#[track_caller]
fn assert_no_children() {
    assert_eq!(reaper().own_children(), [].into());
    assert!(!child_subreaper().unwrap());
}

// ---- outcomes ----

fn outcome(script: &str) -> WorkerResult {
    let job = Job::new(script);
    let mut seen = Seen::default();
    let result = run(&job.launch(), &mut seen);
    assert_nothing_is_left(&seen);
    assert_eq!(result.stdout, fs::read_to_string(&job.stdout).unwrap());
    result
}

fn test_success_result_classifies_success_with_fields_extracted() {
    let line = r#"{"type":"result","subtype":"success","is_error":false,"session_id":"abc123","terminal_reason":"end_turn","stop_reason":null,"result":"did it","num_turns":3,"permission_denials":["x"],"total_cost_usd":0.01,"duration_ms":500}"#;
    let result = outcome(&format!("init; say '{line}'; eof"));
    assert_eq!((result.outcome, result.returncode), (SUCCESS, Some(0)));
    let event = loads(line).unwrap();
    for (name, value) in &result.fields {
        assert_eq!(value, event.get(name).unwrap(), "{name}");
    }
    assert_eq!(result.fields.len(), 10);
    assert_eq!(result.raw_json, Some(event));
}

fn test_nonzero_exit_classifies_failure() {
    let result = outcome("turn; eof; exit 1");
    assert_eq!((result.outcome, result.returncode), (FAILURE, Some(1)));
}

fn test_exit_zero_with_is_error_true_classifies_failure() {
    let result = outcome(r#"init; result ',"is_error":true'; eof"#);
    assert_eq!((result.outcome, result.returncode), (FAILURE, Some(0)));
    assert_eq!(result.field("is_error"), &Value::Bool(true));
}

fn test_non_json_stdout_on_exit_zero_classifies_ambiguous() {
    let result = outcome("say 'not json at all'");
    assert_eq!((result.outcome, result.returncode), (AMBIGUOUS, Some(0)));
    assert_eq!(result.raw_json, None);
}

fn test_a_result_missing_session_id_classifies_ambiguous() {
    let result = outcome(r#"say '{"type":"result","subtype":"success","is_error":false}'"#);
    assert_eq!(result.outcome, AMBIGUOUS);
}

fn test_json_array_classifies_ambiguous() {
    assert_eq!(outcome("say '[1, 2, 3]'").outcome, AMBIGUOUS);
}

fn test_two_json_documents_on_one_line_classify_ambiguous() {
    let result = outcome(r#"say "$(result)$(result)""#);
    assert_eq!(result.outcome, AMBIGUOUS);
}

fn test_hanging_worker_with_short_timeout_classifies_interrupted_and_reaps_group() {
    let job = Job::new("sleep 60 & echo $! > child; wait");
    let mut seen = Seen::default();
    let mut launch = job.launch();
    launch.timeout = Some(1.0);
    let started = Instant::now();
    let result = run(&launch, &mut seen);
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert_eq!((result.outcome, result.returncode), (INTERRUPTED, Some(-9)));
    assert_eq!(state(job.id("child")), None);
    assert_nothing_is_left(&seen);
}

fn test_sigterm_ed_worker_classifies_interrupted() {
    let result = outcome("kill -TERM $$");
    assert_eq!(
        (result.outcome, result.returncode),
        (INTERRUPTED, Some(-15))
    );
}

// ---- the start ----

fn test_launch_starts_no_process_for_any_spelling() {
    let job = Job::new("echo > started");
    for name in USER_ONLY_COMMANDS {
        for task in [
            format!("/{name} 12"),
            format!("run `workflow {name}`."),
            format!("a\n{name}"),
        ] {
            let launch = Launch {
                task: &task,
                ..job.launch()
            };
            let mut seen = Seen::default();
            assert_eq!(
                failure(&launch, &mut seen).raised().0,
                "UserOnlyCommandError"
            );
            assert!(seen.spawn.is_none() && !job.has("started"));
        }
    }
    assert_no_children();
}

fn test_cwd_is_the_target_repository() {
    let job = Job::new("pwd -P > cwd; turn; eof");
    run(&job.launch(), &mut Seen::default());
    let target = job.dir.0.canonicalize().unwrap();
    assert_eq!(job.text("cwd"), target.to_str().unwrap());
}

fn test_stdin_carries_exactly_the_task_line_then_eof_only_at_ending() {
    let job = Job::new("printf %s \"$task\" > task; turn; sleep 0.3; eof");
    let launch = Launch {
        task: "do the bounded thing\né \"x\"",
        ..job.launch()
    };
    let mut seen = Seen::default();
    assert_eq!(run(&launch, &mut seen).outcome, SUCCESS);
    let task: serde_json::Value = serde_json::from_str(&job.text("task")).unwrap();
    let message = serde_json::json!({"role": "user", "content": launch.task});
    assert_eq!(
        task,
        serde_json::json!({"type": "user", "message": message})
    );
    assert!(!job.has("more"));
    assert!(job.time("eof") >= seen.ending().at);
    assert_eq!(seen.states(), ["RUNNING", "ENDING", "ENDED"]);
}

fn test_environment_carries_no_pythonpath() {
    let job = Job::new("env > env; turn; eof");
    std::env::set_var("PYTHONPATH", "/should/not/be/inherited");
    std::env::set_var("SOMETHING_ELSE", "is kept");
    run(&job.launch(), &mut Seen::default());
    let env = job.text("env");
    assert!(!env.contains("PYTHONPATH="));
    assert!(env.contains("SOMETHING_ELSE=is kept\n"));
}

fn a_worker_gets_the_git_variables_that_name_no_repository() {
    let job = Job::new("env > env; turn; eof");
    let kept = [
        "GIT_AUTHOR_NAME",
        "GIT_CONFIG_PARAMETERS",
        "GIT_OPTIONAL_LOCKS",
        "GIT_EDITOR",
        "GIT_SEQUENCE_EDITOR",
        "GIT_PAGER",
    ];
    let dropped = [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_EXEC_PATH",
        "GIT_TRACE",
        "GIT_ANYTHING_NEW",
    ];
    for name in kept.iter().chain(&dropped) {
        std::env::set_var(name, "0");
    }
    run(&job.launch(), &mut Seen::default());
    let env = job.text("env");
    let has = |name: &&str| env.lines().any(|line| line == format!("{name}=0"));
    assert_eq!(kept.iter().filter(|name| !has(name)).count(), 0, "{env}");
    assert_eq!(dropped.iter().filter(|name| has(name)).count(), 0, "{env}");
}

fn the_worker_gets_the_whole_command_line() {
    let job = Job::new("printf '%s\\n' \"$@\" > args; turn; eof");
    let tools = ["A(x y)", "B"].map(str::to_owned);
    let mut launch = job.launch();
    (launch.model, launch.effort) = (Some("m"), Some("high"));
    launch.disallowed_tools = &tools;
    run(&launch, &mut Seen::default());
    let args =
        workflow_controller::worker::worker_argv("x", "auto", Some("m"), Some("high"), &tools);
    assert_eq!(job.text("args"), args[1..].join("\n"));
}

fn test_nonexistent_claude_bin_raises_worker_launch_error() {
    let job = Job::new("");
    let missing = job.path("no-such-binary").to_str().unwrap().to_owned();
    let mut launch = job.launch();
    launch.claude_bin = Some(&missing);
    let (class, text) = failure(&launch, &mut Seen::default()).raised();
    assert_eq!(class, "WorkerLaunchError");
    let error = format!("[Errno 2] No such file or directory: '{missing}'");
    assert_eq!(
        text,
        format!("could not launch the Claude worker ('{missing}'): {error}")
    );
    assert_no_children();
}

fn a_worker_that_never_reads_a_long_task_does_not_hold_the_launch() {
    let job = Job::new("");
    fs::write(&job.claude, "#!/bin/bash\nexit 3\n").unwrap();
    let path = job.path("lock");
    let task = "x".repeat(1 << 20); // More than a pipe holds.
    for with_lock in [false, true] {
        let lock = File::create(&path).unwrap();
        let mut launch = job.launch();
        launch.task = &task;
        launch.lifecycle_lock = with_lock.then_some(&lock);
        let mut seen = Seen::default();
        let result = run(&launch, &mut seen);
        assert_eq!((result.outcome, result.returncode), (FAILURE, Some(3)));
        assert_nothing_is_left(&seen);
    }
}

fn what_popen_says_about_a_worker_that_cannot_start() {
    let job = Job::new("echo > started");
    let lock_path = job.path("lock");
    let lock = File::create(&lock_path).unwrap();
    lock.lock().unwrap();
    let plain = job.stdout.to_str().unwrap();
    let missing = job.path("no-such");
    let (named, folder) = (missing.to_str().unwrap(), job.dir.0.to_str().unwrap());
    // The program, the directory, and what follows the program's name.
    let cases = [
        (
            "no-such-claude",
            &*job.dir.0,
            "it was not found on PATH".to_owned(),
        ),
        (
            plain,
            &job.dir.0,
            format!("[Errno 13] Permission denied: '{plain}'"),
        ),
        (
            folder,
            &job.dir.0,
            format!("[Errno 13] Permission denied: '{folder}'"),
        ),
        (
            &job.claude,
            &missing,
            format!("[Errno 2] No such file or directory: PosixPath('{named}')"),
        ),
        (
            &job.claude,
            &job.stdout,
            format!("[Errno 20] Not a directory: PosixPath('{plain}')"),
        ),
    ];
    for passed in [None, Some(&lock)] {
        for (bin, cwd, expected) in &cases {
            let launch = Launch {
                claude_bin: Some(bin),
                cwd,
                lifecycle_lock: passed,
                ..job.launch()
            };
            let mut seen = Seen::default();
            let (class, text) = failure(&launch, &mut seen).raised();
            assert_eq!(class, "WorkerLaunchError");
            assert_eq!(
                text,
                format!("could not launch the Claude worker ('{bin}'): {expected}")
            );
            assert!(seen.spawn.is_none());
            assert_no_children();
        }
    }
    let mut launch = job.launch();
    launch.model = Some("a\0b");
    let (class, text) = failure(&launch, &mut Seen::default()).raised();
    assert_eq!((class, &*text), ("ValueError", "embedded null byte"));
    assert!(!job.has("started"));
    drop(lock);
    File::open(&lock_path).unwrap().try_lock().unwrap();
}

fn test_an_unopenable_stream_file_is_worker_launch_error_with_no_worker() {
    let job = Job::new("echo > started");
    let missing = job.path("no/such");
    let expected = format!(
        "[Errno 2] No such file or directory: '{}'",
        missing.display()
    );
    for (stdout_path, stderr_path) in [(&missing, &job.stderr), (&job.stdout, &missing)] {
        let launch = Launch {
            stdout_path,
            stderr_path,
            ..job.launch()
        };
        let (class, text) = failure(&launch, &mut Seen::default()).raised();
        assert_eq!(class, "WorkerLaunchError");
        assert!(text.ends_with(&expected), "{text}");
        assert!(!job.has("started"));
        assert_no_children();
    }
}

fn test_on_spawn_receives_the_worker_process_before_the_wait() {
    let job = Job::new("echo $$ > pid; file release; turn; eof");
    let mut seen = Seen {
        on_spawn: Some(Box::new(|spawn| {
            let pid = spawn.worker.pid;
            assert_eq!(job.id("pid"), pid);
            assert_eq!(
                spawn.worker,
                workflow_controller::worker::capture_worker_process(proc(), pid)
            );
            assert_eq!(spawn.worker.pgid, Some(pid));
            assert!(spawn.worker.start_ticks.is_some());
            assert!(spawn.tag.starts_with("launch-") && spawn.tag.len() == 23);
            for pid in [pid, spawn.anchor.pid] {
                assert_eq!(
                    (session_of(pid).unwrap(), group_of(pid).unwrap()),
                    (pid, pid)
                );
            }
            job.touch("release"); // Only now can the worker finish.
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
}

/// What a process has open: Python's worker has the same, with the lock under its number in the
/// Controller.
fn the_worker_has_its_streams_and_the_lock_and_nothing_else() {
    // It starts nothing that needs a pipe of its own until it was looked at.
    let job = Job::new("init; file release; turn; eof");
    let path = job.path("lock");
    let lock = File::create(&path).unwrap();
    lock.lock().unwrap();
    let mut launch = job.launch();
    launch.lifecycle_lock = Some(&lock);
    let open = |pid: i32| {
        let entries = fs::read_dir(format!("/proc/{pid}/fd")).unwrap();
        let mut files: Vec<_> = entries
            .filter_map(|entry| {
                let path = entry.unwrap().path();
                let number: i32 = path.file_name()?.to_str()?.parse().ok()?;
                Some((number, fs::read_link(path).ok()?.to_str()?.to_owned()))
            })
            // Bash has its script open under a high number.
            .filter(|(_, file)| *file != job.claude)
            .collect();
        files.sort();
        files
    };
    let mut seen = Seen {
        on_state: Some(Box::new(|spawn, state, _| {
            if state == "RUNNING" {
                let files = open(spawn.worker.pid);
                let names: Vec<&str> = files.iter().map(|(_, file)| &**file).collect();
                let [pipe, stdout, stderr, held] = names[..] else {
                    panic!("{files:?}");
                };
                assert!(pipe.starts_with("pipe:"));
                assert_eq!(Path::new(stdout), job.stdout);
                assert_eq!(Path::new(stderr), job.stderr);
                assert_eq!(Path::new(held), path);
                // The first turn does not wait for the anchor, which sets its handler last.
                until(|| catches_sigusr1(proc(), spawn.anchor.pid));
                assert!(open(spawn.anchor.pid).iter().any(|(_, file)| file == pipe));
                job.touch("release");
            }
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&launch, &mut seen).outcome, SUCCESS);
    assert!(lock.as_raw_fd() > 2);
    drop(lock);
    File::open(&path).unwrap().try_lock().unwrap();
}

// ---- callbacks that fail ----

const LEAVES_A_CHILD: &str = "sleep 60 & echo $! > child; wait";

fn test_on_spawn_oserror_propagates_unchanged_after_the_group_is_killed_and_reaped() {
    let job = Job::new("file release");
    let mut seen = Seen {
        on_spawn: Some(Box::new(|_| Err(Fail::Own("no space left")))),
        ..Seen::default()
    };
    assert!(matches!(
        failure(&job.launch(), &mut seen),
        Fail::Own("no space left")
    ));
    assert_nothing_is_left(&seen);
}

fn test_on_spawn_keyboard_interrupt_propagates_unchanged_after_the_group_is_killed_and_reaped() {
    let job = Job::new("file release");
    let mut seen = Seen {
        on_spawn: Some(Box::new(|_| Err(Fail::Interrupt))),
        ..Seen::default()
    };
    assert!(matches!(failure(&job.launch(), &mut seen), Fail::Interrupt));
    assert_nothing_is_left(&seen);
}

fn test_on_spawn_failure_kills_the_whole_group_including_a_descendant() {
    let job = Job::new(LEAVES_A_CHILD);
    let mut seen = Seen {
        on_spawn: Some(Box::new(|_| {
            job.id("child");
            Err(Fail::Own("flush failed"))
        })),
        ..Seen::default()
    };
    assert!(matches!(failure(&job.launch(), &mut seen), Fail::Own(_)));
    assert_eq!(state(job.id("child")), None);
    assert_nothing_is_left(&seen);
}

fn a_callback_that_panics_leaves_nothing_behind() {
    for place in ["spawn", "RUNNING", "ENDING", "DRAINING", "drain"] {
        let job = Job::new("(exec >&- 2>&-; sleep 60) & echo $! > child; turn; eof");
        let mut seen = Seen {
            on_spawn: Some(Box::new(|_| {
                job.id("child");
                assert_ne!(place, "spawn", "scripted");
                Ok(())
            })),
            on_state: Some(Box::new(|_, state, _| {
                assert_ne!(place, state, "scripted");
                Ok(())
            })),
            on_drain: Some(Box::new(|_| {
                assert_ne!(place, "drain", "scripted");
                Ok(())
            })),
            ..Seen::default()
        };
        let launched = catch_unwind(AssertUnwindSafe(|| {
            launch(&job.launch(), &mut seen).is_ok()
        }));
        let panic = launched.expect_err("no panic");
        assert!(panic.downcast_ref::<String>().unwrap().contains("scripted"));
        assert_eq!(state(job.id("child")), None, "{place}");
        assert_nothing_is_left(&seen);
    }
}

fn a_failed_state_change_ends_everything() {
    for place in ["RUNNING", "ENDING", "DRAINING"] {
        let job = Job::new("(exec >&- 2>&-; sleep 60) & echo $! > child; turn; eof");
        let mut seen = Seen {
            on_state: Some(Box::new(|_, state, _| {
                job.id("child");
                if state == place {
                    return Err(Fail::Own("the record"));
                }
                Ok(())
            })),
            ..Seen::default()
        };
        assert!(matches!(
            failure(&job.launch(), &mut seen),
            Fail::Own("the record")
        ));
        assert_eq!(state(job.id("child")), None, "{place}");
        assert_nothing_is_left(&seen);
    }
}

// ---- time and streams ----

fn test_timeout_none_waits_for_a_worker_silent_longer_than_any_former_default() {
    let job = Job::new("sleep 1; turn; eof");
    let started = Instant::now();
    let result = run(&job.launch(), &mut Seen::default());
    assert_eq!((result.outcome, result.returncode), (SUCCESS, Some(0)));
    assert!(started.elapsed() >= Duration::from_secs(1));
}

fn test_control_the_same_silent_worker_under_the_former_limit_is_interrupted() {
    let job = Job::new("sleep 20; turn; eof");
    let mut launch = job.launch();
    launch.timeout = Some(0.3);
    let started = Instant::now();
    let result = run(&launch, &mut Seen::default());
    assert_eq!((result.outcome, result.returncode), (INTERRUPTED, Some(-9)));
    assert!(started.elapsed() < Duration::from_secs(5));
}

fn test_bytes_reach_stdout_path_while_the_worker_is_still_running() {
    let job = Job::new("init; tool t1 Bash '{}'; file release; answer t1; result; eof");
    let mut partial = String::new();
    let mut seen = Seen {
        on_state: Some(Box::new(|spawn, state, _| {
            if state == "RUNNING" {
                let read = || fs::read_to_string(&job.stdout).unwrap();
                until(|| read().lines().count() == 2);
                assert!(runs(spawn.worker.pid));
                partial = read();
                job.touch("release");
            }
            Ok(())
        })),
        ..Seen::default()
    };
    let result = run(&job.launch(), &mut seen);
    drop(seen);
    assert_eq!(result.outcome, SUCCESS);
    assert_eq!(result.stdout.lines().count(), 4);
    assert!(partial.ends_with('\n') && result.stdout.starts_with(&partial));
}

fn test_stderr_reaches_stderr_path() {
    let job = Job::new("echo 'a warning' >&2; turn; eof");
    let result = run(&job.launch(), &mut Seen::default());
    assert_eq!(fs::read_to_string(&job.stderr).unwrap(), "a warning\n");
    assert_eq!(result.stderr, "a warning\n");
}

// ---- the drain ----

/// Launch a worker that leaves `left` behind, which writes its id and the time of its end.
fn drained(left: &str) -> (Job, WorkerResult, Vec<(i32, Vec<i32>)>, i32) {
    let script = format!("turn; {left} & echo $! > left; eof");
    let job = Job::new(&script);
    let mut seen = Seen::default();
    let result = run(&job.launch(), &mut seen);
    assert!(job.time("left-ended") <= now(), "it did not wait");
    assert_nothing_is_left(&seen);
    assert_eq!(seen.states(), ["RUNNING", "ENDING", "DRAINING", "ENDED"]);
    let worker = seen.worker();
    (job, result, seen.drains, worker)
}

fn test_a_same_group_descendant_holding_stdout_is_waited_for() {
    let (job, result, drains, worker) = drained("(sleep 1.5; date +%s.%N > left-ended)");
    assert_eq!(result.outcome, SUCCESS);
    assert_eq!(drains.len(), 1);
    // The descendant and its `sleep`.
    assert!(drains[0].0 == worker && drains[0].1.contains(&job.id("left")));
}

fn test_a_same_group_descendant_that_closed_its_streams_is_still_waited_for() {
    let left = "(exec <&- >&- 2>&-; sleep 1.5; date +%s.%N > left-ended)";
    let (job, result, drains, _) = drained(left);
    assert_eq!(result.outcome, SUCCESS);
    assert!(drains.len() == 1 && drains[0].1.contains(&job.id("left")));
}

fn test_a_setsid_descendant_is_owned_and_waited_for() {
    let (_, result, drains, _) = drained("setsid bash -c 'sleep 1.5; date +%s.%N > left-ended'");
    assert_eq!(result.outcome, SUCCESS);
    assert_eq!(drains, []);
}

fn test_with_no_descendant_on_group_drain_is_never_called() {
    let job = Job::new("turn; eof");
    let mut seen = Seen::default();
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    assert_eq!(seen.drains, []);
}

/// The leader was reaped, so its group is not looked up through it.
fn test_a_timeout_during_the_drain_kills_the_group_without_getpgid() {
    let job = Job::new("turn; (exec <&- >&- 2>&-; exec sleep 60) & echo $! > left; eof");
    let mut launch = job.launch();
    launch.timeout = Some(2.5);
    let mut seen = Seen::default();
    let started = Instant::now();
    let result = run(&launch, &mut seen);
    assert!(started.elapsed() < Duration::from_secs(6));
    assert_eq!((result.outcome, result.returncode), (INTERRUPTED, Some(0)));
    assert_eq!(seen.drains, [(seen.worker(), vec![job.id("left")])]);
    assert_eq!(state(job.id("left")), None);
    assert_nothing_is_left(&seen);
}

fn test_on_group_drain_raising_ends_the_group_and_propagates() {
    for interrupt in [false, true] {
        let job = Job::new(
            "turn; (exec <&- >&- 2>&-; exec sleep 60) & echo $! > left; setsid sleep 60 & echo $! > far; eof",
        );
        let mut seen = Seen {
            on_drain: Some(Box::new(|_| {
                Err(if interrupt {
                    Fail::Interrupt
                } else {
                    Fail::Own("the drain")
                })
            })),
            ..Seen::default()
        };
        let failed = failure(&job.launch(), &mut seen);
        assert_eq!(matches!(failed, Fail::Interrupt), interrupt);
        assert_eq!(matches!(failed, Fail::Own("the drain")), !interrupt);
        assert_eq!((state(job.id("left")), state(job.id("far"))), (None, None));
        assert_nothing_is_left(&seen);
    }
}

// ---- the anchor ----

/// What a process has open; nothing once it is gone.
fn files(pid: i32) -> Vec<String> {
    let entries = fs::read_dir(format!("/proc/{pid}/fd"))
        .into_iter()
        .flatten();
    let targets = entries.filter_map(|entry| fs::read_link(entry.ok()?.path()).ok());
    targets
        .map(|file| file.to_str().unwrap().to_owned())
        .collect()
}

fn is_free(path: &Path) -> bool {
    File::open(path).unwrap().try_lock().is_ok()
}

fn test_the_anchor_holds_the_pipe_and_the_lock_and_releases_only_stdin_at_ending() {
    // The descendant has no descriptor, so while draining only the anchor holds the lock.
    let job = Job::new(
        "turn; bash -c 'for fd in /proc/$$/fd/*; do n=${fd##*/}; eval \"exec $n>&-\"; done; sleep 1' & eof",
    );
    let path = job.path("lock");
    let lock = File::create(&path).unwrap();
    lock.lock().unwrap();
    let copy = lock.try_clone().unwrap();
    let mut launch = job.launch();
    launch.lifecycle_lock = Some(&copy);
    let mut seen = Seen {
        on_state: Some(Box::new(|spawn, state, _| {
            if state == "RUNNING" {
                // The first turn does not wait for the anchor, which sets its handler last.
                until(|| catches_sigusr1(proc(), spawn.anchor.pid));
            }
            let anchor = files(spawn.anchor.pid);
            let pipes = anchor
                .iter()
                .filter(|file| file.starts_with("pipe:"))
                .count();
            let held = anchor.iter().any(|file| Path::new(file) == path);
            match state {
                // The worker's stdin, and both ends of the pipe for its own requests.
                "RUNNING" => assert!(pipes == 3 && held, "{anchor:?}"),
                "DRAINING" => assert!(pipes == 2 && held && !is_free(&path), "{anchor:?}"),
                "ENDED" => assert_eq!(anchor, [""; 0]),
                _ => {}
            }
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&launch, &mut seen).outcome, SUCCESS);
    assert_eq!(seen.states(), ["RUNNING", "ENDING", "DRAINING", "ENDED"]);
    assert_nothing_is_left(&seen);
    assert!(!is_free(&path));
    drop(seen);
    drop((lock, copy));
    assert!(is_free(&path));
}

fn test_after_a_timeout_the_anchor_is_neither_alive_nor_a_zombie() {
    let job = Job::new("sleep 60");
    let mut launch = job.launch();
    launch.timeout = Some(0.5);
    let mut seen = Seen::default();
    assert_eq!(run(&launch, &mut seen).outcome, INTERRUPTED);
    assert_eq!(state(seen.anchor()), None);
}

fn test_the_anchor_environment_is_empty_under_an_inherited_ownership_tag() {
    std::env::set_var(OWNERSHIP_VAR, "outer-job");
    let job = Job::new("printf %s \"$WORKFLOW_CONTROLLER_OWNERSHIP\" > tags; turn; eof");
    let mut seen = Seen {
        on_spawn: Some(Box::new(|spawn| {
            let environ = fs::read(format!("/proc/{}/environ", spawn.anchor.pid)).unwrap();
            assert_eq!(environ, b"");
            assert_eq!(link(format!("/proc/{}/cwd", spawn.anchor.pid)), "/");
            Ok(())
        })),
        ..Seen::default()
    };
    assert_eq!(run(&job.launch(), &mut seen).outcome, SUCCESS);
    assert_eq!(
        job.text("tags"),
        format!("outer-job:{}", seen.spawn.as_ref().unwrap().tag)
    );
}

// ---- interrupts, and another Controller ----

fn an_interrupt_before_the_anchor_ends_the_worker() {
    // The first check comes before the worker's start.
    let job = Job::new("echo > started; sleep 60");
    let mut seen = Seen::default();
    seen.interrupt.store(true, Ordering::SeqCst);
    assert!(matches!(failure(&job.launch(), &mut seen), Fail::Interrupt));
    assert!(seen.spawn.is_none() && !job.has("started"));
    assert_no_children();

    // The worker does not read a task that is larger than the pipe, so the launch waits there.
    fs::write(&job.claude, "#!/bin/bash\necho $$ > pid\nexec sleep 60\n").unwrap();
    let task = "x".repeat(1 << 20);
    let launch = Launch {
        task: &task,
        ..job.launch()
    };
    let mut seen = Seen::default();
    let (interrupt, pid) = (seen.interrupt.clone(), job.path("pid"));
    let thread = std::thread::spawn(move || {
        until(|| fs::read_to_string(&pid).is_ok_and(|text| text.ends_with('\n')));
        std::thread::sleep(Duration::from_millis(100));
        interrupt.store(true, Ordering::SeqCst);
    });
    assert!(matches!(failure(&launch, &mut seen), Fail::Interrupt));
    thread.join().unwrap();
    assert!(seen.spawn.is_none());
    assert_eq!(state(job.id("pid")), None);
    assert_no_children();
}

/// Kill it and wait for its end, which comes some time after the signal.
fn end_child(pid: i32) {
    sys_access::signal_process(pid, Signal::Kill).unwrap();
    until(|| !runs(pid));
}

fn an_interrupt_ends_nothing_and_another_controller_goes_on() {
    let job = Job::new("init; file release; result; eof");
    let mut seen = Seen::default();
    let interrupt = seen.interrupt.clone();
    seen.on_state = Some(Box::new(move |_, state, _| {
        if state == "RUNNING" {
            interrupt.store(true, Ordering::SeqCst);
        }
        Ok(())
    }));
    assert!(matches!(failure(&job.launch(), &mut seen), Fail::Interrupt));
    let spawn = seen.spawn.clone().unwrap();
    assert!(runs(spawn.worker.pid) && runs(spawn.anchor.pid));
    assert!(!child_subreaper().unwrap());

    job.touch("release");
    let mut other = Seen::default();
    let result = result(
        follow(&job, &spawn, "RUNNING", &mut other, |_| {})
            .unwrap()
            .unwrap(),
    );
    // Its exit status is not known here.
    assert_eq!((result.outcome, result.returncode), (SUCCESS, None));
    // The turn that was open is known already.
    assert_eq!(other.states(), ["ENDING", "ENDED"]);
    assert!(!runs(spawn.worker.pid) && !runs(spawn.anchor.pid));
}

/// A Controller that is killed: it launches the worker in `dir` and writes its record there.
fn earlier_controller(dir: &Path) -> ExitCode {
    let path = |name: &str| dir.join(name);
    let (stdout, stderr) = (path("stdout"), path("stderr"));
    let lock = File::create(path("lock")).unwrap();
    lock.lock().unwrap();
    let claude = path("claude").to_str().unwrap().to_owned();
    let launch = Launch {
        claude_bin: Some(&claude),
        lifecycle_lock: Some(&lock),
        ownership_tag: Some("the-job"),
        ..Launch::new("the task", dir, "auto", &stdout, &stderr)
    };
    let mut seen = Seen {
        on_spawn: Some(Box::new(|spawn| {
            let record = [&spawn.worker, &spawn.anchor].map(|process| json(&process.to_dict()));
            fs::write(path("record.new"), serde_json::to_string(&record).unwrap()).unwrap();
            fs::rename(path("record.new"), path("record")).unwrap();
            Ok(())
        })),
        ..Seen::default()
    };
    let _ = workflow_controller::worker::launch(&launch, &mut seen);
    ExitCode::SUCCESS
}

/// The worker and the anchor of a Controller that was killed, as its record names them.
fn orphaned_job(job: &Job) -> Spawn {
    let mut command = Command::new(exe());
    command
        .arg("controller")
        .arg(&job.dir.0)
        .stdin(Stdio::null());
    let mut controller = command.spawn().unwrap();
    until(|| job.has("record"));
    let record: Vec<serde_json::Value> = serde_json::from_str(&job.text("record")).unwrap();
    let process = |n: usize| {
        let pid = record[n]["pid"].as_i64().unwrap() as i32;
        let process = workflow_controller::worker::capture_worker_process(proc(), pid);
        assert_eq!(json(&process.to_dict()), record[n]);
        process
    };
    let spawn = Spawn {
        worker: process(0),
        anchor: process(1),
        tag: "the-job".to_owned(),
    };
    until(|| fs::metadata(&job.stdout).unwrap().len() > 0);
    controller.kill().unwrap();
    controller.wait().unwrap();
    spawn
}

fn a_worker_outlives_its_controller_and_is_picked_up() {
    let job = Job::new("turn begun b1; file release; notified b1; eof; echo > ended");
    let spawn = orphaned_job(&job);
    std::thread::sleep(Duration::from_millis(300));
    assert!(runs(spawn.worker.pid) && runs(spawn.anchor.pid));
    // Nobody can start a second worker beside it.
    assert!(!is_free(&job.path("lock")));
    let (worker, anchor) = (spawn.worker.to_dict(), spawn.anchor.to_dict());
    let owned = scan_recorded_owned_processes(Some("the-job"), &worker, &anchor, &[]).unwrap();
    assert!(owned.1);

    let mut seen = Seen {
        on_state: Some(Box::new(|_, state, _| {
            if state == "WAITING" {
                job.touch("release");
            }
            Ok(())
        })),
        ..Seen::default()
    };
    let result = result(
        follow(&job, &spawn, "RUNNING", &mut seen, |_| {})
            .unwrap()
            .unwrap(),
    );
    assert_eq!((result.outcome, result.returncode), (SUCCESS, None));
    assert_eq!(seen.states(), ["WAITING", "RUNNING", "ENDING", "ENDED"]);
    assert!(job.has("ended"));
    assert!(!runs(spawn.worker.pid) && !runs(spawn.anchor.pid));
    assert!(is_free(&job.path("lock")));
}

fn a_detached_job_is_drained_by_another_controller() {
    let job = Job::new("setsid sleep 60 & echo $! > left; turn; eof");
    let path = job.path("lock");
    let lock = File::create(&path).unwrap();
    lock.lock().unwrap();
    let mut launch = job.launch();
    launch.lifecycle_lock = Some(&lock);
    launch.timing.drain_detach_seconds = Num::from(1);
    let mut seen = Seen::default();
    let end = detached(workflow_controller::worker::launch(&launch, &mut seen).unwrap());
    let left = job.id("left");
    assert_eq!(end.returncode, Some(0));
    let remaining: Vec<_> = end
        .remaining_pids()
        .iter()
        .map(|pid| pid.to_i64())
        .collect();
    assert_eq!(remaining, [Some(left.into())]);
    assert_eq!(seen.states(), ["RUNNING", "ENDING", "DRAINING"]);
    let spawn = seen.spawn.clone().unwrap();
    assert!(runs(left) && runs(spawn.anchor.pid));
    drop(lock);
    assert!(!is_free(&path));

    let offset = seen.ending().details["ending_offset"].as_i64().unwrap();
    let (offset, owned) = (Value::int(offset), [end.remaining[0].to_dict()]);
    let timing = |seconds: i64| Timing {
        drain_detach_seconds: Num::from(seconds),
        ..Timing::default()
    };
    let drain = |seen: &mut Seen<'_>, seconds: i64| {
        seen.spawn = Some(spawn.clone());
        let (worker, anchor) = (spawn.worker.to_dict(), spawn.anchor.to_dict());
        let state = Value::Str("DRAINING".to_owned());
        let record = workflow_controller::worker::Reattach {
            ownership_tag: Some(&spawn.tag),
            state: &state,
            owned_processes: &owned,
            ending_offset: &offset,
            timing: timing(seconds),
            ..workflow_controller::worker::Reattach::new(&job.stdout, &job.stderr, &worker, &anchor)
        };
        workflow_controller::worker::reattach(&record, seen)
            .unwrap()
            .unwrap()
    };
    // It is still there: nothing is ended, once more.
    detached(drain(&mut Seen::default(), 1));
    assert!(runs(left) && runs(spawn.anchor.pid) && !is_free(&path));
    end_child(left);
    let mut seen = Seen::default();
    let result = result(drain(&mut seen, 20));
    assert_eq!((result.outcome, seen.states()), (SUCCESS, vec!["ENDED"]));
    assert!(!runs(spawn.anchor.pid) && is_free(&path));
}

/// With the `/proc` of an outer namespace nobody outside the worker's group can be signalled. When
/// the time is over, what is left is not taken for ended.
fn a_process_that_cannot_be_ended_from_here_keeps_the_job() {
    if given_number().is_none() {
        let mut any = sh("exec sleep 60").spawn().unwrap();
        inside(
            "a_process_that_cannot_be_ended_from_here_keeps_the_job",
            &any,
        );
        assert!(is_untouched(&mut any));
        return;
    }
    // What the group had ends with it.
    let job = Job::new("sleep 60 & turn; exec sleep 60");
    let mut launch = job.launch();
    launch.timeout = Some(2.0);
    let ended = workflow_controller::worker::launch(&launch, &mut Seen::default()).unwrap();
    assert_eq!(result(ended).outcome, INTERRUPTED);

    let job = Job::new("setsid sleep 60 & echo $! > left; turn; exec sleep 60");
    let path = job.path("lock");
    let lock = File::create(&path).unwrap();
    lock.lock().unwrap();
    let mut launch = job.launch();
    launch.lifecycle_lock = Some(&lock);
    launch.timeout = Some(2.0);
    let mut seen = Seen::default();
    let end = detached(workflow_controller::worker::launch(&launch, &mut seen).unwrap());
    assert_eq!(end.returncode, Some(-9));
    // It is shown with its number in `/proc`.
    assert_eq!(end.remaining.len(), 1, "{:?}", end.remaining);
    assert_eq!(end.remaining[0].cmdline, Value::Str("sleep 60".to_owned()));
    assert!(matches!(Value::from(end.drain_detach_seconds), Value::Int(n) if n == "0"));
    assert!(!seen.states().contains(&"ENDED"));
    // Its number here is the one that its own shell gave it.
    let left = fs::read_to_string(job.path("left")).unwrap();
    let left = left.trim().parse().unwrap();
    assert!(sys_access::group_exists(left).unwrap());
    drop(lock);
    assert!(!is_free(&path), "the anchor has ended");

    // Also without it the job is not over while the anchor runs.
    sys_access::signal_process(left, Signal::Kill).unwrap();
    let spawn = seen.spawn.clone().unwrap();
    let (worker, anchor) = (spawn.worker.to_dict(), spawn.anchor.to_dict());
    let offset = Value::int(0);
    let resume = || {
        let record = workflow_controller::worker::Reattach {
            ownership_tag: Some(&spawn.tag),
            ending_offset: &offset,
            ..workflow_controller::worker::Reattach::new(&job.stdout, &job.stderr, &worker, &anchor)
        };
        workflow_controller::worker::reattach(&record, &mut Seen::default())
    };
    let Err(refused) = resume() else {
        panic!("over while the anchor runs");
    };
    let (class, told) = refused.raised();
    assert_eq!(class, "LifecycleWorkerUnverifiableError");
    assert!(told.contains("cannot be reached from here"), "{told}");
    assert!(!is_free(&path));
    sys_access::signal_process(spawn.anchor.pid, Signal::Kill).unwrap();
    until(|| sys_access::reap(spawn.anchor.pid).unwrap());
    let ended = result(resume().unwrap().unwrap());
    assert_eq!(ended.returncode, None);
}

fn a_reattached_worker_is_never_ended() {
    let job = Job::new("init; sleep 60 & echo $! > child; file release");
    let spawn = orphaned_job(&job);
    let alive = || runs(spawn.worker.pid) && runs(spawn.anchor.pid) && runs(job.id("child"));
    let mut failing = Seen {
        on_state: Some(Box::new(|_, _, _| Err(Fail::Own("the record")))),
        ..Seen::default()
    };
    let failed = follow(&job, &spawn, "STARTING", &mut failing, |_| {});
    assert!(matches!(failed, Err(Fail::Own("the record"))) && alive());

    let mut panicking = Seen {
        on_state: Some(Box::new(|_, _, _| panic!("scripted"))),
        ..Seen::default()
    };
    let caught = catch_unwind(AssertUnwindSafe(|| {
        follow(&job, &spawn, "STARTING", &mut panicking, |_| {}).is_ok()
    }));
    assert!(caught.is_err() && alive());

    let mut interrupted = Seen::default();
    interrupted.interrupt.store(true, Ordering::SeqCst);
    let failed = follow(&job, &spawn, "RUNNING", &mut interrupted, |_| {});
    assert!(matches!(failed, Err(Fail::Interrupt)) && alive());

    // An anchor with other start ticks is somebody else.
    let mut other = spawn.clone();
    other.anchor.start_ticks = Some(workflow_core::pyfmt::conv::PyInt::from_i64(1));
    job.touch("release");
    let mut seen = Seen::default();
    let end = follow(&job, &other, "RUNNING", &mut seen, |record| {
        record.timing.drain_detach_seconds = Num::from(1);
    });
    assert!(matches!(end, Ok(Some(Supervised::Detached(_)))));
    assert!(runs(spawn.anchor.pid) && runs(job.id("child")));
}
