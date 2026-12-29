//! The worker's children with real processes and signals: reaping, ownership, kills, the anchor.
//!
//! Each test runs in a PID namespace of its own (`tests/namespace`). The same program is also the
//! anchor.

#![deny(unsafe_code)]

mod command_scene;
#[macro_use]
mod namespace;
mod own_home;

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use workflow_controller::anchor;
use workflow_controller::job::{end_group, JobError, JobProcesses, Processes, Site};
use workflow_controller::runtime::Raised;
use workflow_controller::value::Value;
use workflow_controller::worker::{
    capture_worker_process, catches_sigusr1, end_anchor, end_drained_group, end_recorded_process,
    group_members, kill_drained_group, kill_process_group, reaper, reattach,
    scan_recorded_owned_processes, spawn_anchor, write_task, Caller, ChildSubreaper,
    LaunchChildren, OwnedProcess, Ownership, PrivateSupervisorLock, Reattach, Timing,
    WorkerProcess, KILL_SETTLE, OWNERSHIP_VAR,
};
use workflow_core::clock::SystemClock;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::sys_access::{self, child_subreaper, group_of, session_of, Signal};
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use command_scene::{CommandScene, Done, SETTINGS, STATE};
use namespace::*;

const TAG: &str = "c13b-children";

const TESTS: &[(&str, fn())] = tests![
    an_orphan_is_reaped_and_the_worker_is_not,
    a_child_in_another_session_needs_an_exclusion,
    a_sweep_in_another_thread_never_takes_an_excluded_child,
    an_orphan_of_our_session_is_reaped_once_seen,
    the_idle_reaper_collects_after_the_launch,
    a_killed_group_ends_and_nothing_else,
    a_group_is_ended_after_its_leader,
    everything_owned_is_ended_and_reaped,
    only_the_recorded_process_is_ended,
    no_number_of_another_namespace_gets_a_signal,
    a_sweep_with_the_numbers_of_another_namespace_reaps_nobody,
    the_anchor_holds_the_pipe_and_the_lock_and_releases_only_stdin,
    a_failing_anchor_writes_to_neither_descriptor,
    the_task_is_written_whole_or_to_nobody,
    a_private_supervisor_lock_is_held_and_removed,
    a_job_beside_the_proc_of_another_namespace_stays_held_until_its_anchor_has_ended,
    a_lost_controller_beside_the_proc_of_another_namespace_leaves_the_lock_to_the_anchor,
    a_reviewer_beside_the_proc_of_another_namespace_can_leave_a_process_and_a_warning_says_so,
];

fn main() -> ExitCode {
    start_launcher_if_asked();
    anchor::start_if_asked();
    namespace::main(TESTS)
}

/// A launch as `launch` makes one: its worker is registered before the gate is let go.
struct Launch {
    // In the order in which they are dropped: the last sweep comes after the subreaper's end.
    subreaper: ChildSubreaper,
    children: LaunchChildren,
    worker: Child,
    process: WorkerProcess,
    ids: Vec<i32>,
}

impl Launch {
    fn start(script: &str) -> Launch {
        let mut children = LaunchChildren::new(reaper());
        let subreaper = ChildSubreaper::enter();
        assert!(subreaper.is_enabled());
        children.baseline = Some(reaper().own_children());
        let mut command = in_session(script);
        command.env(OWNERSHIP_VAR, format!("outer:{TAG}"));
        let held = reaper().hold();
        let (worker, ids) = listing(command);
        children.add(id(&worker), None);
        drop(held);
        let process = capture_worker_process(proc(), id(&worker));
        children.add(id(&worker), process.start_ticks.clone());
        Launch {
            subreaper,
            children,
            worker,
            process,
            ids,
        }
    }

    fn sweep_until(&self, mut condition: impl FnMut() -> bool) {
        until(|| {
            self.children.collect(false);
            condition()
        });
    }
}

// ---- reaping ----

fn an_orphan_is_reaped_and_the_worker_is_not() {
    assert!(!child_subreaper().unwrap());
    // The worker ends first; its orphan has a session of its own.
    let mut launch = Launch::start("setsid sleep 0.4 & echo $!; exec >&-; sleep 0.1; exit 3");
    let orphan = launch.ids[0];
    launch.sweep_until(|| state(orphan).is_none());
    // It was a zombie through many sweeps.
    launch.sweep_until(|| state(id(&launch.worker)) == Some('Z'));
    launch.children.collect(true);
    assert_eq!(launch.worker.wait().unwrap().code(), Some(3));
    assert!(child_subreaper().unwrap());
    drop(launch.subreaper);
    assert!(!child_subreaper().unwrap());
    drop(launch.children);
    assert_eq!(reaper().own_children(), BTreeSet::new());
}

fn a_child_in_another_session_needs_an_exclusion() {
    let mut launch = LaunchChildren::new(reaper());
    launch.baseline = Some(BTreeSet::new());
    let ended = |child: &Child| until(|| state(id(child)) == Some('Z'));

    let mut ours = sh("exit 5").spawn().unwrap();
    ended(&ours);
    launch.collect(true);
    assert_eq!(ours.wait().unwrap().code(), Some(5));

    let status = reaper().exclude_from_reaping(
        || in_session("exit 6").spawn(),
        id,
        |mut child| {
            ended(&child);
            launch.collect(true);
            child.wait().unwrap().code()
        },
    );
    assert_eq!(status.unwrap(), Some(6));

    // Without it the exit status is lost.
    let mut taken = in_session("exit 7").spawn().unwrap();
    ended(&taken);
    launch.collect(true);
    assert_eq!(taken.wait().unwrap_err().raw_os_error(), Some(10));
}

fn a_sweep_in_another_thread_never_takes_an_excluded_child() {
    let (stop, stopped) = std::sync::mpsc::channel::<()>();
    let sweeper = std::thread::spawn(move || {
        let mut launch = LaunchChildren::new(reaper());
        launch.baseline = Some(BTreeSet::new());
        let mut sweeps = 0;
        while stopped.try_recv().is_err() {
            launch.collect(true);
            sweeps += 1;
        }
        sweeps
    });
    for n in 0..50 {
        let code = n + 1;
        let spawn = || in_session(&format!("exit {code}")).spawn();
        let wait = |mut child: Child| {
            until(|| state(id(&child)) == Some('Z'));
            child.wait().unwrap().code()
        };
        let status = reaper().exclude_from_reaping(spawn, id, wait);
        assert_eq!(status.unwrap(), Some(code));
    }
    stop.send(()).unwrap();
    assert!(sweeper.join().unwrap() > 100);
}

fn an_orphan_of_our_session_is_reaped_once_seen() {
    let _subreaper = ChildSubreaper::enter();
    let mut launch = LaunchChildren::new(reaper());
    launch.baseline = Some(BTreeSet::new());
    let mut command = sh("sleep 0.3 & echo $!; exec >&-; read line; exit 4");
    command.stdin(Stdio::piped());
    let (mut child, ids) = listing(command);
    let grandchild = ids[0];
    assert_eq!(session_of(grandchild).unwrap(), session_of(0).unwrap());
    launch.collect(false); // It sees whose child it is.
    drop(child.stdin.take());
    until(|| state(id(&child)) == Some('Z'));
    until(|| {
        launch.collect(false);
        state(grandchild).is_none()
    });
    assert_eq!(child.wait().unwrap().code(), Some(4));
}

fn the_idle_reaper_collects_after_the_launch() {
    let mut launch = Launch::start("setsid sleep 0.8 & echo $!; exec >&-");
    let orphan = launch.ids[0];
    launch.worker.wait().unwrap();
    launch.sweep_until(|| reaper().own_children().contains(&orphan));
    drop(launch);
    assert!(runs(orphan));
    until(|| state(orphan).is_none());
    assert!(reaper().stop_idle_reaper(LIMIT));
}

// ---- kills ----

fn a_killed_group_ends_and_nothing_else() {
    let script = "sleep 60 & member=$!; setsid sleep 60 & echo $member $!; exec >&-; wait";
    let (mut leader, ids) = listing(in_session(script));
    let (member, other) = (ids[0], ids[1]);
    until(|| group_of(other).is_ok_and(|group| group == other));
    assert_eq!(group_of(member).unwrap(), id(&leader));
    let mut bystander = sh("sleep 60").spawn().unwrap();

    // Our own group, also through a child of it.
    kill_process_group(std::process::id() as i32).unwrap();
    kill_process_group(id(&bystander)).unwrap();
    kill_drained_group(&Value::int(group_of(0).unwrap().into())).unwrap();
    assert!(runs(id(&leader)) && runs(member));

    kill_process_group(id(&leader)).unwrap();
    leader.wait().unwrap();
    until(|| !runs(member));
    kill_process_group(id(&leader)).unwrap(); // It is gone.
    assert!(runs(other) && runs(id(&bystander)));
    sys_access::signal_process(other, Signal::Kill).unwrap();
    bystander.kill().unwrap();
    bystander.wait().unwrap();
}

fn a_group_is_ended_after_its_leader() {
    let (mut leader, ids) = listing(in_session("sleep 60 & echo $!; exec >&-"));
    let process = capture_worker_process(proc(), id(&leader));
    leader.wait().unwrap();
    // Its leader is gone, so its group is not found through the leader.
    kill_process_group(process.pid).unwrap();
    let (empty, members) = group_members(proc(), &process).unwrap();
    assert!(!empty);
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].to_i64(), Some(ids[0].into()));
    let started = Instant::now();
    end_drained_group(proc(), &process).unwrap();
    assert!(started.elapsed() < KILL_SETTLE);
    assert!(group_members(proc(), &process).unwrap().0);
    assert!(!runs(ids[0]));
    kill_drained_group(&Value::int(process.pid.into())).unwrap();
}

fn everything_owned_is_ended_and_reaped() {
    let mut bystander = in_session("sleep 60").spawn().unwrap();
    // One in the group, one that keeps only the tag, one that only adoption shows, and a daemon.
    // The daemon is a shell that waits at a pipe: it runs under any name, which not every `sleep` does.
    let script = r#"exec bash -c '
        pipe=$(mktemp -u); mkfifo "$pipe"; exec 9<> "$pipe"; rm "$pipe"
        sleep 61 & a=$!
        setsid sleep 62 & b=$!
        c=$(env -i PATH="$PATH" setsid sleep 63 >/dev/null & echo $!)
        setsid bash -c "exec -a gpg-agent bash -c \"read -rt 64 <&9\"" & echo $a $b $c $!
        exec >&-; wait'"#;
    let mut launch = Launch::start(script);
    let [group, tagged, adopted, daemon] = launch.ids[..] else {
        panic!("{:?}", launch.ids);
    };
    let baseline = launch.children.baseline.clone().unwrap();
    let mut owned = Ownership::new(TAG, &launch.process, None, baseline.clone(), true);
    let sources = |owned: &Ownership| {
        let entries = owned.entries().into_iter();
        entries
            .map(|e| (e.pid.to_i64(), e.source))
            .collect::<Vec<_>>()
    };
    let expected = |list: &[(i32, &str)]| {
        let mut list = list.to_vec();
        list.sort_unstable();
        let entry = |(pid, source): (i32, &str)| (Some(pid.into()), Value::Str(source.to_owned()));
        list.into_iter().map(entry).collect::<Vec<_>>()
    };
    let all = expected(&[(group, "group"), (tagged, "tag"), (adopted, "adopted")]);
    until(|| {
        owned.scan(reaper());
        sources(&owned) == all && !owned.excluded_entries().is_empty()
    });
    assert!(owned.verifiable());
    let daemons = owned.excluded_entries();
    assert_eq!(daemons.len(), 1);
    assert_eq!((daemons[0].pid, daemons[0].pattern), (daemon, "gpg-agent"));
    let mut outside = vec![tagged, adopted];
    outside.sort_unstable();
    assert_eq!(owned.outside_group(), outside);

    kill_process_group(id(&launch.worker)).unwrap();
    launch.worker.wait().unwrap();
    owned.end_outside_group(proc()).unwrap();
    reaper().reap_killed_children(&baseline, owned.pgid(), owned.outside_group());
    for pid in [group, tagged, adopted] {
        assert_eq!(state(pid), None, "{pid} is there");
    }
    assert!(runs(daemon) && runs(id(&bystander)));
    owned.scan(reaper());
    assert_eq!(owned.entries(), []);

    sys_access::signal_process(daemon, Signal::Kill).unwrap();
    launch.sweep_until(|| state(daemon).is_none());
    bystander.kill().unwrap();
    bystander.wait().unwrap();
}

fn only_the_recorded_process_is_ended() {
    let mut sleeper = sh("exec sleep 60").spawn().unwrap();
    let process = capture_worker_process(proc(), id(&sleeper));
    let ticks = process.start_ticks.clone().unwrap().to_i64().unwrap();
    let identity = |ticks| {
        let items = [("pid", process.pid.into()), ("start_ticks", ticks)];
        Value::Dict(items.map(|(k, n)| (k.to_owned(), Value::int(n))).into())
    };
    assert!(end_recorded_process(proc(), &identity(ticks + 1), KILL_SETTLE).unwrap());
    assert!(runs(process.pid));
    // A number without a start time is nobody's.
    for start_ticks in [
        Value::None,
        Value::Str(ticks.to_string()),
        Value::Bool(true),
    ] {
        let pid = ("pid".to_owned(), Value::int(process.pid.into()));
        let recorded = Value::Dict(vec![pid, ("start_ticks".to_owned(), start_ticks)]);
        let is_unknown = recorded.get("start_ticks") == Some(&Value::None);
        let has_ended = end_recorded_process(proc(), &recorded, Duration::ZERO).unwrap();
        assert!(runs(process.pid), "{recorded:?}");
        assert_eq!(has_ended, !is_unknown, "{recorded:?}");
        if is_unknown {
            let gone = identity(ticks + 1);
            let why = "was recorded without its start time: the process with that number may be \
                       another program's and got no signal";
            follow_without_reaching_the_anchor((&recorded, why), &gone, &mut sleeper);
        }
    }
    let settle = LIMIT / 2;
    // A zombie counts as gone.
    assert!(end_recorded_process(proc(), &identity(ticks), settle).unwrap());
    assert_eq!(state(process.pid), Some('Z'));
    sleeper.wait().unwrap();
}

// ---- the `/proc` of an outer namespace ----

/// A number that `/proc` shows for an owned process is that of an unrelated one here. No signal goes
/// there, and who wanted to send it learns that.
fn no_number_of_another_namespace_gets_a_signal() {
    let Some(number) = given_number() else {
        use_up_numbers();
        let mut command = in_session("exec sleep 60");
        let mut owned = command.env(OWNERSHIP_VAR, TAG).spawn().unwrap();
        inside("no_number_of_another_namespace_gets_a_signal", &owned);
        assert!(is_untouched(&mut owned));
        return;
    };
    let mut unrelated = bystander(number);
    let mut worker = in_session("exec sleep 60").spawn().unwrap();
    let process = capture_worker_process(proc(), id(&worker));
    let mut owned = Ownership::new(TAG, &process, None, BTreeSet::new(), false);
    owned.scan(reaper());
    // It is shown as what it is there: a process that is left.
    assert_eq!(owned.outside_group(), [number]);
    let all_sent = owned.end_outside_group(proc()).unwrap();
    assert!(is_untouched(&mut unrelated), "of a scan");
    assert!(!all_sent);

    // As the record of a Controller of the outer namespace has it.
    let stat = fs::read_to_string(format!("/proc/{number}/stat")).unwrap();
    let ticks = stat.split_whitespace().nth(21).unwrap().parse().unwrap();
    let identity = |pid: i64| {
        let items = [("pid", pid), ("start_ticks", ticks)];
        Value::Dict(items.map(|(k, n)| (k.to_owned(), Value::int(n))).into())
    };
    let recorded = identity(number.into());
    let has_ended = end_recorded_process(proc(), &recorded, Duration::ZERO).unwrap();
    assert!(is_untouched(&mut unrelated), "of a record");
    assert!(!has_ended);

    let why = "still runs and cannot be reached from here: /proc shows the process numbers of \
               another PID namespace";
    let gone = identity(i32::MAX.into());
    follow_without_reaching_the_anchor((&recorded, why), &gone, &mut unrelated);

    let left = OwnedProcess {
        pid: PyInt::from_i64(number.into()),
        start_ticks: Value::int(ticks),
        source: Value::Str("tag".to_owned()),
        cmdline: Value::Str(String::new()),
    };
    let processes = JobProcesses {
        scan: &|_| Ok((vec![left.clone()], true)),
        guidance: &|_| Ok(String::new()),
        on: &Processes::system(),
    };
    let record = Value::Dict(vec![("job_id".to_owned(), Value::Str("job".to_owned()))]);
    let (clock, never) = (SystemClock, Interrupts::never());
    let site = Site::new(Path::new("/"), Path::new("/"), &clock, &never);
    let Err(JobError::Refused(refused)) = end_group(&record, &processes, &site) else {
        panic!("not refused");
    };
    assert!(is_untouched(&mut unrelated), "of a job of Codex");
    let message = refused.to_string();
    assert!(message.contains("could not be ended"), "{message}");
    assert!(message.contains("no signal was sent"), "{message}");

    // The worker itself is our child.
    kill_process_group(id(&worker)).unwrap();
    assert!(!worker.wait().unwrap().success());
}

struct Nobody;

impl Caller for Nobody {
    type Error = Raised;
}

/// The request to the recorded anchor, and its end. Each is refused, and the text says `why`.
fn follow_without_reaching_the_anchor(
    (anchor, why): (&Value, &str),
    gone: &Value,
    unrelated: &mut Child,
) {
    let Some(Value::Int(pid)) = anchor.get("pid") else {
        panic!("no number: {anchor:?}");
    };
    let text = format!(
        "the stdin anchor (pid {pid}) {why}. It ends itself 60 s after the last process of the job; \
         then run this again",
    );
    let dir = Dir::new();
    let streams = ["out", "err"].map(|name| dir.0.join(name));
    streams.iter().for_each(|path| fs::write(path, "").unwrap());
    let offset = Value::int(0);
    let timing = Timing {
        anchor_ready_seconds: 0.0,
        ..Timing::default()
    };
    for (what, worker, ending_offset) in [
        ("the request", anchor, &offset),
        ("the end", gone, &Value::None),
    ] {
        let record = Reattach {
            ending_offset,
            timing: timing.clone(),
            ..Reattach::new(&streams[0], &streams[1], worker, anchor)
        };
        let error = reattach(&record, &mut Nobody).unwrap_err();
        assert!(is_untouched(unrelated), "{what}");
        assert_eq!(error.class_name(), "LifecycleWorkerUnverifiableError");
        assert_eq!(error.to_string(), text, "{what}");
    }
}

/// A sweep takes a number of the outer namespace for no child of ours.
fn a_sweep_with_the_numbers_of_another_namespace_reaps_nobody() {
    let Some(number) = given_number() else {
        // Only the runner's first process has a child there, and this test is the only one: 2.
        assert_eq!(std::process::id(), 2);
        let mut any = sh("exec sleep 60").spawn().unwrap();
        inside(
            "a_sweep_with_the_numbers_of_another_namespace_reaps_nobody",
            &any,
        );
        assert!(is_untouched(&mut any));
        return;
    };
    assert!(number > 2);
    let mut ours = sh("exit 7").spawn().unwrap();
    assert_eq!(id(&ours), 2);
    std::thread::sleep(Duration::from_millis(200));
    let mut launch = LaunchChildren::new(reaper());
    launch.baseline = Some(BTreeSet::new());
    launch.collect(true);
    assert_eq!(ours.wait().unwrap().code(), Some(7));
}

// ---- the anchor ----

/// A lock file that somebody else opens anew.
fn is_free(path: &Path) -> bool {
    match File::open(path).unwrap().try_lock() {
        Ok(()) => true,
        Err(TryLockError::WouldBlock) => false,
        Err(e) => panic!("{e}"),
    }
}

fn link(path: String) -> PathBuf {
    fs::read_link(path).unwrap()
}

fn the_anchor_holds_the_pipe_and_the_lock_and_releases_only_stdin() {
    let dir = Dir::new();
    let path = dir.0.join("lifecycle.lock");
    let lifecycle = File::create(&path).unwrap();
    lifecycle.lock().unwrap();
    let supervisor = PrivateSupervisorLock::take().unwrap();
    let mut worker = sh("exec sleep 60").spawn().unwrap();
    let process = capture_worker_process(proc(), id(&worker));
    let (mut read, write) = io::pipe().unwrap();
    let mut anchor = spawn_anchor(
        &write,
        &process,
        TAG,
        supervisor.path(),
        Some(&lifecycle),
        &Timing::default(),
    )
    .unwrap();
    let pid = id(&anchor);
    until(|| catches_sigusr1(proc(), pid));
    assert_eq!(session_of(pid).unwrap(), pid);
    assert_eq!(fs::read(format!("/proc/{pid}/environ")).unwrap(), b"");
    assert_eq!(link(format!("/proc/{pid}/cwd")), Path::new("/"));
    let pipe = link(format!("/proc/self/fd/{}", write.as_raw_fd()));
    let null = Path::new("/dev/null");
    let standard = || (0..3).all(|fd| link(format!("/proc/{pid}/fd/{fd}")) == null);
    let open = |file: &Path| {
        let fds = fs::read_dir(format!("/proc/{pid}/fd")).unwrap();
        let mut files = fds.filter_map(|fd| fs::read_link(fd.unwrap().path()).ok());
        files.any(|found| found == file)
    };
    assert!(standard() && open(&pipe) && open(&path));

    // Our own copies go.
    drop((write, lifecycle));
    assert!(!is_free(&path));
    let mut request = Command::new("kill");
    request.args(["-USR1", &pid.to_string()]);
    assert!(request.status().unwrap().success());
    assert_eq!(read.read(&mut [0; 8]).unwrap(), 0);
    assert!(standard() && !open(&pipe) && open(&path));
    assert!(runs(pid) && !is_free(&path));

    end_anchor(&mut anchor);
    assert_eq!(state(pid), None);
    end_anchor(&mut anchor); // Once more is no error.
    assert!(is_free(&path));
    assert_eq!(fs::metadata(&path).unwrap().size(), 0);
    worker.kill().unwrap();
    worker.wait().unwrap();
}

fn a_failing_anchor_writes_to_neither_descriptor() {
    let dir = Dir::new();
    let path = dir.0.join("lifecycle.lock");
    let options = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path);
    let lifecycle = options.unwrap();
    let mut command = sh("echo $$; read line");
    command.stdin(Stdio::piped());
    let (mut worker, _) = listing(command);
    // No time to wait between two checks: the anchor ends with an error.
    let timing = Timing {
        anchor_poll_seconds: -1.0,
        ..Timing::default()
    };
    let process = WorkerProcess {
        start_ticks: None,
        ..capture_worker_process(proc(), id(&worker))
    };
    let (mut read, write) = io::pipe().unwrap();
    let missing = dir.0.join("no-supervisor.lock");
    let mut anchor =
        spawn_anchor(&write, &process, TAG, &missing, Some(&lifecycle), &timing).unwrap();
    drop(write);
    let mut written = Vec::new();
    read.read_to_end(&mut written).unwrap();
    assert_eq!(written, b"");
    assert_eq!(anchor.wait().unwrap().code(), Some(1));
    assert_eq!(fs::read(&path).unwrap(), b"");
    drop(worker.stdin.take());
    worker.wait().unwrap();
}

fn no_check() -> Result<(), WorkflowError> {
    Ok(())
}

fn the_task_is_written_whole_or_to_nobody() {
    let task = "é\n".repeat(200_000); // More than a pipe holds.
    let (mut read, mut write) = io::pipe().unwrap();
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        read.read_to_string(&mut text).unwrap();
        text
    });
    write_task(&mut write, &task, no_check).unwrap();
    drop(write);
    let line = reader.join().unwrap();
    assert_eq!(line, workflow_controller::worker::task_line(&task).unwrap());

    let (read, mut write) = io::pipe().unwrap();
    drop(read);
    write_task(&mut write, &task, no_check).unwrap();
    assert!(write.write(b"x").is_err());
    let mut full = File::options().write(true).open("/dev/full").unwrap();
    assert_eq!(
        write_task(&mut full, "x", no_check).unwrap_err().class(),
        "OSError"
    );
}

fn a_private_supervisor_lock_is_held_and_removed() {
    let lock = PrivateSupervisorLock::take().unwrap();
    let path = lock.path().to_owned();
    let directory = path.parent().unwrap().to_owned();
    let name = directory.file_name().unwrap().to_str().unwrap();
    assert!(name.starts_with("workflow-controller-supervisor-"));
    assert_eq!(fs::metadata(&directory).unwrap().mode() & 0o777, 0o700);
    assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
    assert!(anchor::supervisor_attached(&path));
    let other = PrivateSupervisorLock::take().unwrap();
    assert_ne!(other.path(), path);
    drop(lock);
    assert!(!directory.exists());
    assert!(!anchor::supervisor_attached(&path));
}

// ---- whole commands with the `/proc` of an outer namespace ----

/// Runs `scene`, a part of the test `name`, in a PID namespace inside this one that keeps this `/proc`. It
/// is the first process there: it gets every orphan, and reaps none that it does not ask for.
fn with_the_proc_outside(name: &str, scene: fn()) {
    if given_number().is_some() {
        return scene();
    }
    // The numbers inside are in use here, by others.
    use_up_numbers();
    let mut bystanders: Vec<Child> = (0..3)
        .map(|_| in_session("exec sleep 115").spawn().unwrap())
        .collect();
    inside(name, &bystanders[0]);
    assert!(bystanders.iter_mut().all(is_untouched));
}

/// The state letter of the process with the number `pid` in this namespace; `None` when it is gone.
/// `/proc` shows it under another number, and its number here as the last one of `NSpid`.
fn state_inside(pid: i32) -> Option<char> {
    let entries = fs::read_dir(proc()).unwrap();
    entries.flatten().find_map(|entry| {
        let status = fs::read_to_string(entry.path().join("status")).ok()?;
        let field = |name: &str| status.lines().find_map(|line| line.strip_prefix(name));
        let mut numbers = field("NSpid:")?.split_whitespace().skip(1);
        let is_it = numbers.next() == Some(&pid.to_string()) && numbers.next().is_none();
        is_it.then(|| field("State:").unwrap().trim().chars().next())?
    })
}

fn runs_inside(pid: i32) -> bool {
    !matches!(state_inside(pid), None | Some('Z' | 'X'))
}

/// Ends a process of this namespace that lost its parent. It stays a zombie, as where nobody reaps it.
fn end_unreaped(pid: i32) {
    sys_access::signal_process(pid, Signal::Kill).unwrap();
    until(|| state_inside(pid) == Some('Z'));
}

/// For a stand-in: it leaves a process in a session of its own, whose number is then in the file `left`.
const LEAVES: &str = r#"
setsid sh -c 'echo $$ > "$0.new"; mv "$0.new" "$0"; exec sleep 300' "$here/left" > /dev/null 2>&1 < /dev/null &
until [ -e "$here/left" ]; do sleep 0.05; done
"#;

fn number(value: &Json) -> i32 {
    value.as_i64().unwrap().try_into().unwrap()
}

#[track_caller]
fn assert_refused(done: &Done, why: &str) {
    assert_eq!(done.code, Some(45), "{done:?}");
    assert!(done.err.contains(why), "{done:?}");
}

/// The job is as the lost or ended Controller left it.
#[track_caller]
fn assert_open(scene: &CommandScene, state: &str) {
    let job = scene.job().unwrap();
    assert_eq!(job["status"], "LAUNCHED", "{job}");
    assert_eq!(job["worker_state"]["state"], state, "{job}");
}

const HELD: &str = "another Controller or a previous worker holds the lifecycle lock";

fn a_job_beside_the_proc_of_another_namespace_stays_held_until_its_anchor_has_ended() {
    let name = "a_job_beside_the_proc_of_another_namespace_stays_held_until_its_anchor_has_ended";
    with_the_proc_outside(name, || {
        let dir = Dir::new();
        let worker = format!("{LEAVES}turn; eof\n");
        let scene = CommandScene::new(&dir.0, &json!({ "claude": worker }));
        // Its time is over while it waits for what the worker left.
        let done = scene.run(&["--timeout", "10", "step", "repo"]);
        assert_refused(&done, "1 owned process(es) are still running after");
        assert!(done.err.contains("(sleep 300)"), "{done:?}");
        let left: i32 = scene.text("work/left").trim().parse().unwrap();
        assert!(runs_inside(left));
        assert_open(&scene, "DRAINING");
        let job = scene.job().unwrap();
        let id = job["job_id"].as_str().unwrap();
        let anchor = number(&job["worker_anchor"]["pid"]);
        // A later command that judges the record finds no process by a number of that `/proc`, nor by
        // the tag: it cannot tell.
        let recorded = scan_recorded_owned_processes(Some(id), &Value::None, &Value::None, &[]);
        let (found, is_verifiable) = recorded.unwrap();
        assert!(found.is_empty() && !is_verifiable, "{found:?}");
        let abandon = ["resume", "--abandon", id, "repo"];
        let acknowledged = [
            "resume",
            "--abandon",
            id,
            "--acknowledge-unverifiable-worker",
            "repo",
        ];
        let unknown = "without --acknowledge-unverifiable-worker";
        // The start time of the anchor could not be read, so nothing is followed.
        let unusable = "was recorded without its start time";

        assert_refused(&scene.run(&["resume", "repo"]), unusable);
        assert_refused(&scene.run(&abandon), unknown);
        assert_refused(&scene.run(&acknowledged), HELD);
        assert!(runs_inside(left) && runs_inside(anchor));
        assert_open(&scene, "DRAINING");

        // Only the anchor is left.
        end_unreaped(left);
        assert_refused(&scene.run(&["resume", "repo"]), unusable);
        assert_refused(&scene.run(&abandon), unknown);
        assert_refused(&scene.run(&acknowledged), HELD);
        assert!(runs_inside(anchor));
        assert_open(&scene, "DRAINING");

        // It has ended, but it is still there for the kernel.
        end_unreaped(anchor);
        assert_refused(&scene.run(&["resume", "repo"]), unusable);
        assert_open(&scene, "DRAINING");
        assert_refused(&scene.run(&abandon), unknown);
        let done = scene.run(&acknowledged);
        assert_eq!(done.code, Some(0), "{done:?}");
        assert_eq!(state_inside(anchor), Some('Z'));
        assert_eq!(scene.job().unwrap()["status"], "FAILED");
    });
}

fn a_lost_controller_beside_the_proc_of_another_namespace_leaves_the_lock_to_the_anchor() {
    let name =
        "a_lost_controller_beside_the_proc_of_another_namespace_leaves_the_lock_to_the_anchor";
    with_the_proc_outside(name, || {
        let dir = Dir::new();
        let worker = "init; words; until [ -e \"$here/go\" ]; do sleep 0.05; done; result\n";
        let scene = CommandScene::new(&dir.0, &json!({ "claude": worker }));
        let path = scene.search(&["bin"]);
        let mut controller = scene.command(path, &["step", "repo"]).spawn().unwrap();
        until(|| {
            let job = scene.job();
            job.is_some_and(|job| job["worker_state"]["state"] == "RUNNING")
        });
        controller.kill().unwrap();
        controller.wait().unwrap();
        fs::write(scene.path("work/go"), "").unwrap();
        let job = scene.job().unwrap();
        let id = job["job_id"].as_str().unwrap();
        let worker = number(&job["worker_process"]["pid"]);
        let anchor = number(&job["worker_anchor"]["pid"]);
        until(|| state_inside(worker) == Some('Z'));

        let is_orphaned = || {
            let (worker, tag) = (PyInt::from_i64(worker.into()), OsStr::new(id));
            let lock = scene.path("rt/jobs").join(id).join("supervisor.lock");
            anchor::orphaned(proc(), false, &worker, None, tag, &lock).unwrap()
        };
        assert!(!is_orphaned(), "the anchor would end itself");
        let acknowledge = "--acknowledge-unverifiable-worker";
        let abandon = ["resume", "--abandon", id, acknowledge, "repo"];
        assert_refused(&scene.run(&["resume", "repo"]), HELD);
        let unknown = scene.run(&["resume", "--abandon", id, "repo"]);
        assert_refused(&unknown, "without --acknowledge-unverifiable-worker");
        assert_refused(&scene.run(&abandon), HELD);
        assert!(runs_inside(anchor));
        assert_open(&scene, "RUNNING");

        // Without the anchor the job can be given up, whether or not somebody reaps the worker.
        end_unreaped(anchor);
        let held = scene.run(&["resume", "repo"]);
        assert_refused(&held, "follow it: ");
        assert_open(&scene, "RUNNING");
        assert!(!is_orphaned());
        let done = scene.run(&abandon);
        assert_eq!(done.code, Some(0), "{done:?}");
        assert_eq!(scene.job().unwrap()["status"], "FAILED");
        assert!(sys_access::reap(worker).unwrap());
        assert!(is_orphaned(), "a reaped worker is gone");
    });
}

fn a_reviewer_beside_the_proc_of_another_namespace_can_leave_a_process_and_a_warning_says_so() {
    let name =
        "a_reviewer_beside_the_proc_of_another_namespace_can_leave_a_process_and_a_warning_says_so";
    if given_number().is_none() {
        // The rules of this machine for Codex: this namespace shows none.
        let script = "[ ! -e /etc/codex ] || mount -t tmpfs none /etc/codex";
        assert!(sh(script).status().unwrap().success());
    }
    with_the_proc_outside(name, || {
        let dir = Dir::new();
        let phase = "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW";
        let gate = json!({
            "row": "14", "disposition": "external_gate", "satisfied_by": "plan_review_verdict",
            "action": {"id": "plan.review.external", "invocation": null, "worker": {"role": "external"}},
            "basis": {"phase": phase}, "reason": {"code": "awaiting_external_review", "text": "awaiting it"},
            "policy": {"source": "policy.json", "digest": "3", "gate": "acceptance", "mode": "automatic"},
            "snapshot": {"phase": phase, "review_round": {"plan_local": 1, "plan_external": 1}}});
        let state = json!({"schema_version": 1, "active_work_item_id": null, "work_items": {"wi-1": {
            "work_item_id": "wi-1", "phase": phase, "governing_workflow_version": "2.2",
            "checkpoints": {"CP1": {"status": "COMPLETE"}}}}});
        let bundle =
            "# Bundle\n\nbundle_id: b\nbase_commit: c\nwork_item_id: wi-1\nreview_content_id: d\n\
                      plan_revision: 3\nimplementation_revision: 2\n\n## Files\n";
        let scene = CommandScene::new(
            &dir.0,
            &json!({
                "flow": {"next-action": [{"result": gate}]}, "claude": "exit 0\n",
                "codex": format!("{LEAVES}verdict APPROVE\n"), "files": {
                    (STATE): state, (SETTINGS): {"reviewer": {"harness": "codex"}},
                    "repo/docs/bundle/MANIFEST.md": bundle, "repo/docs/feedback/plan.md": "none\n",
                    "home/.codex/auth.json": "{\"tokens\": {\"refresh_token\": \"t\"}}"}}),
        );
        let done = scene.run(&["step", "repo"]);
        let left = scene.text("bin/left");
        let left: i32 = left.trim().parse().unwrap_or_else(|_| panic!("{done:?}"));
        assert!(runs_inside(left), "{done:?}");
        let warning =
            "warning: 1 process(es) that this run started still run and cannot be ended from here";
        assert!(done.err.contains(warning), "{done:?}");
        // The review itself has its end.
        let job = scene.job().unwrap();
        assert_eq!(
            (done.code, &job["status"]),
            (Some(0), &json!("FINISHED")),
            "{job}"
        );
    });
}
