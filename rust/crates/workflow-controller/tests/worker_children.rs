//! The worker's children with real processes and signals: reaping, ownership, kills, the anchor.
//!
//! Each test runs in a PID namespace of its own (`tests/namespace`). The same program is also the
//! anchor.

#![deny(unsafe_code)]

#[macro_use]
mod namespace;

use std::collections::BTreeSet;
use std::fs::{self, File, TryLockError};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::Instant;

use workflow_controller::anchor;
use workflow_controller::value::Value;
use workflow_controller::worker::{
    capture_worker_process, catches_sigusr1, end_anchor, end_drained_group, end_recorded_process,
    group_members, kill_drained_group, kill_process_group, reaper, spawn_anchor, write_task,
    ChildSubreaper, LaunchChildren, Ownership, PrivateSupervisorLock, Timing, WorkerProcess,
    KILL_SETTLE, OWNERSHIP_VAR,
};
use workflow_core::errors::WorkflowError;
use workflow_core::sys_access::{self, child_subreaper, group_of, session_of, Signal};
use workflow_platform::process::start_launcher_if_asked;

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
    the_anchor_holds_the_pipe_and_the_lock_and_releases_only_stdin,
    a_failing_anchor_writes_to_neither_descriptor,
    the_task_is_written_whole_or_to_nobody,
    a_private_supervisor_lock_is_held_and_removed,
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
    let settle = LIMIT / 2;
    // A zombie counts as gone.
    assert!(end_recorded_process(proc(), &identity(ticks), settle).unwrap());
    assert_eq!(state(process.pid), Some('Z'));
    sleeper.wait().unwrap();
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
    // The anchor ends with an error at its first check: the worker's name is not UTF-8.
    let script = "printf '\\377' > /proc/$$/comm; echo $$; read line";
    let mut command = sh(script);
    command.stdin(Stdio::piped());
    let (mut worker, _) = listing(command);
    let process = WorkerProcess {
        start_ticks: None,
        ..capture_worker_process(proc(), id(&worker))
    };
    let (mut read, write) = io::pipe().unwrap();
    let missing = dir.0.join("no-supervisor.lock");
    let mut anchor = spawn_anchor(
        &write,
        &process,
        TAG,
        &missing,
        Some(&lifecycle),
        &Timing::default(),
    )
    .unwrap();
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
