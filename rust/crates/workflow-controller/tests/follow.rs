//! Follows real files, processes and locks, in a thread and as a command does. What each line says
//! is compared with Python's in the parity cases of `observe.follow`.

mod processes;

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use processes::{sleeper, start, wait_until, Proc, Scratch, LIMIT};
use workflow_controller::job::{supervisor_lock_rel_path, JobError, Processes, Result};
use workflow_controller::observe::{
    job_activity, read_job, render_json, Clock, FdSink, Follow, LineSink, SystemTiming, Timing,
    ACTIVITY_WAITING, REPLAY_EVENTS,
};
use workflow_controller::worker::{capture_worker_process, PROC};
use workflow_core::sys_access::pipe;
use workflow_platform::process::Interrupts;

const RUN: &str = "c22c-run";
const JOB: &str = "c22c-job";
/// Longer than any of these tests, so that no heartbeat comes.
const NEVER: f64 = 3600.0;

/// A runtime folder with records and logs written by hand.
struct Runtime(Scratch);

impl Runtime {
    fn new() -> Self {
        Runtime(Scratch::new())
    }

    fn path(&self, name: &str) -> PathBuf {
        let path = self.0.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    /// Replaces a record in one step, as the Controller does.
    fn record(&self, kind: &str, id: &str, fields: &str) {
        let new = self.path(&format!("{kind}/{id}.new"));
        fs::write(&new, format!("{{{fields}}}\n")).unwrap();
        fs::rename(new, self.path(&format!("{kind}/{id}.json"))).unwrap();
    }

    fn run(&self, state: &str, more: &str) {
        let controller = identity(std::process::id() as i32);
        self.record(
            "runs",
            RUN,
            &format!(r#""state":"{state}","controller_process":{controller}{more}"#),
        );
    }

    fn job(&self, status: &str, worker: &str, more: &str) {
        self.record(
            "jobs",
            JOB,
            &format!(
                r#""job_id":"{JOB}","target_repo":"/repo","status":"{status}","created_at":"2026-01-01T00:00:00Z","ownership_tag":"c22c-follow-{}","worker_process":{worker}{more}"#,
                std::process::id()
            ),
        );
    }

    fn append(&self, log: &str, text: &str) {
        let mut options = OpenOptions::new();
        let mut file = options
            .append(true)
            .create(true)
            .open(self.path(log))
            .unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    fn event(&self, event: &str) {
        self.append(
            &format!("runs/{RUN}/events.jsonl"),
            &format!("{{\"event\":{event}}}\n"),
        );
    }

    fn worker_says(&self, text: &str) {
        self.append(
            &format!("jobs/{JOB}/worker.stdout"),
            &format!("{{\"type\":\"assistant\",\"message\":{{\"content\":\"{text}\"}}}}\n"),
        );
    }

    /// Every file and folder with its time and content.
    fn tree(&self) -> BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)> {
        fn walk(folder: &Path, into: &mut BTreeMap<PathBuf, (SystemTime, Option<Vec<u8>>)>) {
            let changed = fs::metadata(folder).unwrap().modified().unwrap();
            into.insert(folder.to_owned(), (changed, None));
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    walk(&path, into);
                } else {
                    let changed = fs::metadata(&path).unwrap().modified().unwrap();
                    let content = fs::read(&path).unwrap();
                    into.insert(path, (changed, Some(content)));
                }
            }
        }
        let mut found = BTreeMap::new();
        walk(self.0.path(), &mut found);
        found
    }
}

fn identity(pid: i32) -> String {
    let process = capture_worker_process(Path::new(PROC), pid).to_dict();
    render_json(&process).unwrap()
}

fn ended() -> String {
    let mut child = start(&["sleep", "60"], 0);
    let recorded = identity(child.pid());
    child.kill().unwrap();
    child.wait().unwrap();
    recorded
}

/// Lines that another thread can look at.
#[derive(Default)]
struct Lines(Mutex<Vec<String>>);

impl Lines {
    /// The lines without the time and the name of the source.
    fn bodies(&self) -> Vec<String> {
        let lines = self.0.lock().unwrap();
        let body = |line: &String| line.splitn(3, ' ').nth(2).unwrap_or(line).trim().to_owned();
        lines.iter().map(body).collect()
    }

    fn wait_for(&self, text: &str) {
        wait_until(text, || self.bodies().iter().any(|line| line == text));
    }
}

impl LineSink for &Lines {
    fn write_line(&mut self, text: &str) -> io::Result<()> {
        self.0.lock().unwrap().push(text.to_owned());
        Ok(())
    }
}

#[derive(Default)]
struct Options<'a> {
    interrupts: Option<&'a Interrupts>,
    stop: Option<&'a AtomicBool>,
    heartbeat_seconds: Option<f64>,
}

#[derive(Clone, Copy)]
enum What {
    Run,
    Job,
}

fn follow(root: &Path, what: What, options: Options, sink: &mut dyn LineSink) -> Result<()> {
    let never = Interrupts::never();
    let follow = Follow {
        runtime_root: root,
        processes: &Processes::system(),
        timing: &SystemTiming::new(),
        interrupts: options.interrupts.unwrap_or(&never),
        stop: options.stop,
        from_start: true,
        json_output: false,
        heartbeat_seconds: options.heartbeat_seconds.unwrap_or(NEVER),
        replay_events: REPLAY_EVENTS,
    };
    match what {
        What::Run => follow.run(RUN, sink),
        What::Job => follow.job(JOB, sink),
    }
}

/// Follows in a thread while `watch` looks at it.
fn in_thread(
    runtime: &Runtime,
    what: What,
    heartbeat_seconds: Option<f64>,
    lines: &Lines,
    watch: impl FnOnce(&AtomicBool, &dyn Fn() -> bool),
) {
    let stop = &AtomicBool::new(false);
    std::thread::scope(|scope| {
        let _stop = Stop(stop);
        let thread = scope.spawn(move || {
            let options = Options {
                stop: Some(stop),
                heartbeat_seconds,
                ..Options::default()
            };
            follow(runtime.0.path(), what, options, &mut &*lines)
        });
        watch(stop, &|| thread.is_finished());
        wait_until("the end", || thread.is_finished());
        thread.join().unwrap().unwrap();
    });
}

/// Sets the flag at the end of a scope, so that a failed test does not wait for its thread.
struct Stop<'a>(&'a AtomicBool);

impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn a_thread_follows_a_run_until_it_ends() {
    let runtime = Runtime::new();
    runtime.run("running", "");
    runtime.event(r#""run_started""#);
    let lines = Lines::default();
    in_thread(&runtime, What::Run, None, &lines, |_, ended| {
        wait_until("the first line", || !lines.bodies().is_empty());
        runtime.job("LAUNCHED", "null", "");
        runtime.run("running", &format!(r#","job_ids":["{JOB}"]"#));
        runtime.worker_says("live text");
        lines.wait_for("live text");
        assert!(!ended());
        runtime.run("ended", "");
        runtime.event(r#""run_ended","exit_code":0"#);
    });
    assert_eq!(lines.bodies().last().unwrap(), "run ended: exit 0");
}

#[test]
fn a_stop_shows_what_was_written_before_it() {
    let runtime = Runtime::new();
    runtime.run("running", "");
    runtime.event(r#""run_started""#);
    let lines = Lines::default();
    in_thread(&runtime, What::Run, None, &lines, |stop, _| {
        wait_until("the first line", || !lines.bodies().is_empty());
        runtime.event(r#""step_started","n":1"#);
        stop.store(true, Ordering::Release);
    });
    assert_eq!(lines.bodies().last().unwrap(), "step 1");
}

#[test]
fn an_interrupted_run_hands_over_to_the_job_of_a_real_worker() {
    let runtime = Runtime::new();
    let mut worker = sleeper();
    runtime.job("LAUNCHED", &identity(worker.pid()), "");
    runtime.run("interrupted", &format!(r#","current_job_id":"{JOB}""#));
    runtime.event(r#""run_interrupted""#);
    let lines = Lines::default();
    in_thread(&runtime, What::Run, None, &lines, |_, ended| {
        lines.wait_for(&format!(
            "run {RUN} was interrupted; worker for job {JOB} is still running; following the job"
        ));
        runtime.worker_says("still working");
        lines.wait_for("still working");
        assert!(!ended());
        worker.kill().unwrap();
        worker.wait().unwrap();
    });
    let last = format!("worker exited; job {JOB} awaits resume");
    assert_eq!(lines.bodies().last().unwrap(), &last);
}

#[test]
fn a_run_whose_controller_has_ended_ends_the_follow() {
    let runtime = Runtime::new();
    let fields = format!(r#""state":"running","controller_process":{}"#, ended());
    runtime.record("runs", RUN, &fields);
    let lines = Lines::default();
    follow(runtime.0.path(), What::Run, Options::default(), &mut &lines).unwrap();
    assert_eq!(
        lines.bodies(),
        ["controller process is gone; run record was not closed"]
    );
}

fn waiting(runtime: &Runtime, worker: &Proc) -> File {
    let state = r#","worker_state":{"state":"WAITING","turns":3,"waiting_on":{"tasks":[{"task_id":"suite","description":"tests"}]}}"#;
    runtime.job("LAUNCHED", &identity(worker.pid()), state);
    let mut options = OpenOptions::new();
    let options = options.write(true).create(true).truncate(true);
    options
        .open(runtime.path(&supervisor_lock_rel_path(JOB)))
        .unwrap()
}

#[test]
fn the_activity_names_the_real_holder_of_the_lock_and_changes_nothing() {
    let runtime = Runtime::new();
    let worker = sleeper();
    let lock = waiting(&runtime, &worker);
    lock.lock().unwrap();
    let before = runtime.tree();
    let record = read_job(runtime.0.path(), JOB).unwrap();
    let activity = job_activity(
        &record,
        runtime.0.path(),
        None,
        &Processes::system(),
        &Clock::system(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(runtime.tree(), before);
    // Another pid namespace cannot tell who holds a lock.
    let (state, pids) = activity.supervisor.unwrap();
    if state != "unknown" {
        assert_eq!((state, pids), ("attached", vec![std::process::id().into()]));
        assert_eq!(activity.label, ACTIVITY_WAITING);
    }
    let text = format!(
        "worker pid {} waiting on 1 background task (suite \"tests\") and 0 wakeups",
        worker.pid()
    );
    assert!(activity.text.starts_with(&text), "{}", activity.text);
}

#[test]
fn a_follow_changes_no_file_and_takes_no_lock() {
    let runtime = Runtime::new();
    let mut worker = sleeper();
    let lock = waiting(&runtime, &worker);
    runtime.worker_says("hello");
    let before = runtime.tree();
    let lines = Lines::default();
    in_thread(&runtime, What::Job, Some(0.1), &lines, |stop, _| {
        let started = Instant::now();
        // A Controller can attach at any time.
        while lines.bodies().len() < 4 {
            lock.try_lock().unwrap();
            lock.unlock().unwrap();
            assert!(started.elapsed() < LIMIT);
            std::thread::sleep(Duration::from_millis(1));
        }
        stop.store(true, Ordering::Release);
    });
    assert_eq!(runtime.tree(), before);
    assert!(worker.try_wait().unwrap().is_none(), "no signal was sent");
}

#[test]
fn a_ctrl_c_ends_only_the_display() {
    let runtime = Runtime::new();
    let mut worker = sleeper();
    runtime.job("LAUNCHED", &identity(worker.pid()), "");
    runtime.worker_says("one");
    let before = runtime.tree();
    for (check, shown) in [(1, 0), (2, 1), (4, 1)] {
        let lines = Lines::default();
        let options = Options {
            interrupts: Some(&Interrupts::at_checks(&[check])),
            ..Options::default()
        };
        let end = follow(runtime.0.path(), What::Job, options, &mut &lines);
        assert!(matches!(end, Err(JobError::Interrupted)), "check {check}");
        assert_eq!(lines.bodies().len(), shown, "check {check}");
    }
    assert_eq!(runtime.tree(), before);
    assert!(worker.try_wait().unwrap().is_none());
}

fn pipe_sink() -> (File, FdSink) {
    let (read, write) = pipe().unwrap();
    let sink = FdSink::with_wait(File::from(write), Duration::from_millis(50));
    (File::from(read), sink)
}

#[test]
fn a_closed_reader_is_a_broken_pipe() {
    let runtime = Runtime::new();
    runtime.run("ended", "");
    runtime.event(r#""run_ended","exit_code":0"#);
    let (read, mut sink) = pipe_sink();
    drop(read);
    let end = follow(runtime.0.path(), What::Run, Options::default(), &mut sink);
    let Err(JobError::Raised(error)) = end else {
        panic!("{end:?}");
    };
    assert_eq!(error.class(), "BrokenPipeError");
}

#[test]
fn a_reader_that_stalls_ends_the_follow_of_a_live_run() {
    let runtime = Runtime::new();
    runtime.run("running", "");
    let event = format!("{{\"event\":\"{}\"}}\n", "x".repeat(1000));
    runtime.append(&format!("runs/{RUN}/events.jsonl"), &event.repeat(3000));
    let (mut read, mut sink) = pipe_sink();
    follow(runtime.0.path(), What::Run, Options::default(), &mut sink).unwrap();
    assert!(sink.is_disabled());
    drop(sink);
    let mut text = String::new();
    read.read_to_string(&mut text).unwrap();
    assert!(text.ends_with('\n') && text.lines().count() < 3000);
}

#[test]
fn a_pipe_with_a_writer_in_place_of_a_log_gives_nothing() {
    let runtime = Runtime::new();
    runtime.run("ended", "");
    runtime.event(r#""run_ended","exit_code":0"#);
    runtime.run("ended", &format!(r#","job_ids":["{JOB}"]"#));
    let fifo = runtime.path(&format!("jobs/{JOB}/worker.stdout"));
    assert!(start(&["mkfifo", fifo.to_str().unwrap()], 0)
        .wait()
        .unwrap()
        .success());
    let mut options = OpenOptions::new();
    let mut held = options.read(true).write(true).open(&fifo).unwrap();
    held.write_all(b"not shown\n").unwrap();
    let lines = Lines::default();
    follow(runtime.0.path(), What::Run, Options::default(), &mut &lines).unwrap();
    assert_eq!(lines.bodies(), ["run ended: exit 0"]);
}

/// The pages that children of this process touched, counted once a child was waited for, and the
/// children that were not.
fn children() -> (u64, String) {
    let stat = fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<&str> = stat.rsplit_once(')').unwrap().1.split(' ').collect();
    let mut open = String::new();
    for thread in fs::read_dir("/proc/self/task").unwrap() {
        let path = thread.unwrap().path().join("children");
        open += &fs::read_to_string(path).unwrap_or_default();
    }
    (fields[9].parse().unwrap(), open)
}

/// Runs alone in a process of its own, because the other tests start programs.
#[test]
fn a_follow_starts_no_process() {
    const ALONE: &str = "C22C_FOLLOW_ALONE";
    if std::env::var_os(ALONE).is_none() {
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "a_follow_starts_no_process", "--nocapture"])
            .env(ALONE, "1")
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let runtime = Runtime::new();
    runtime.job("FINISHED", &ended(), "");
    runtime.event(r#""run_started""#);
    runtime.event(&format!(r#""job_started","job_id":"{JOB}""#));
    runtime.worker_says("hello");
    runtime.event(&format!(
        r#""job_ended","job_id":"{JOB}","status":"FINISHED""#
    ));
    runtime.event(r#""run_ended","exit_code":10"#);
    runtime.run("ended", &format!(r#","job_ids":["{JOB}"]"#));
    let before = children();
    let lines = Lines::default();
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            let (root, mut sink) = (runtime.0.path(), &lines);
            follow(root, What::Run, Options::default(), &mut sink).unwrap();
            // A job that goes on is judged by its processes.
            let options = Options {
                interrupts: Some(&Interrupts::at_checks(&[4])),
                heartbeat_seconds: Some(0.0),
                ..Options::default()
            };
            let state = r#","worker_state":{"state":"DRAINING"}"#;
            let me = identity(std::process::id() as i32);
            runtime.job("LAUNCHED", &me, state);
            let end = follow(root, What::Job, options, &mut sink);
            assert!(matches!(end, Err(JobError::Interrupted)));
        });
        thread.join().unwrap();
    });
    assert_eq!(children(), before);
    let bodies = lines.bodies();
    assert!(bodies.contains(&"hello".to_owned()));
    assert!(bodies.contains(&"run ended: exit 10".to_owned()));
    // The count does notice a child.
    start(&["true"], 0).wait().unwrap();
    assert_ne!(children(), before);
}

#[test]
fn the_real_pause_ends_with_a_ctrl_c() {
    let timing = SystemTiming::new();
    let started = Instant::now();
    let pause = Duration::from_millis(50);
    timing.pause(pause, &Interrupts::never()).unwrap();
    assert!(started.elapsed() >= pause && timing.monotonic() >= 0.05);
    assert!(timing
        .pause(Duration::from_secs(60), &Interrupts::at_checks(&[1]))
        .is_err());
    assert!(started.elapsed() < LIMIT);
}
