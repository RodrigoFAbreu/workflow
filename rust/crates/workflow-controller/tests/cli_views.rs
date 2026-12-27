//! The commands that look at a target, as whole processes: they change nothing, take no lock and
//! send no signal, whatever runs on the target.

mod own_home;
mod processes;
mod scratch_repo;

use own_home::OwnHome;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use processes::{sleeper, stat, wait_until, Proc};
use scratch_repo::Folder;
use serde_json::{json, Value as Json};
use workflow_controller::lock::acquire_lifecycle_lock;
use workflow_controller::value::dumps;
use workflow_controller::worker::capture_worker_process;

const PROGRAM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");

/// Makes the files of a run of the parity cases in the folder `scene`.
const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import cli_target_wrappers as commands
os.umask(0o022)
commands.Scene(Path.cwd() / "scene", {}, json.loads(sys.argv[2]), None)
"#;

struct Scene(Folder);

impl Scene {
    fn new(run: &Json) -> Self {
        let folder = Folder::new();
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let adapters = adapters.join("../../parity/components/controller/adapters");
        let done = Command::new("python3")
            .args(["-B", "-c", BUILD])
            .arg(adapters)
            .arg(run.to_string())
            .current_dir(folder.path())
            .own_home(folder.path())
            .output()
            .unwrap();
        let problem = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "{problem}");
        Scene(folder)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join("scene").join(name)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(PROGRAM);
        let path = std::env::var("PATH").unwrap();
        command
            .args(["--runtime-dir", "rt"])
            .args(args)
            .current_dir(self.path(""))
            .own_home(self.path("home"))
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    /// Every entry below the runtime root, the target and the home: kind, mode, time of change and
    /// content. The copy of the program and its pin are what the start of a command writes.
    fn files(&self) -> BTreeMap<PathBuf, (u32, i64, i64, Vec<u8>)> {
        let mut found = BTreeMap::new();
        let mut open: Vec<_> = ["rt", "repo", "home"].map(|top| self.path(top)).into();
        while let Some(path) = open.pop() {
            let name = path.strip_prefix(self.path("")).unwrap().to_owned();
            if name == Path::new("rt/binary") || name == Path::new("rt/identity.json") {
                continue;
            }
            let info = fs::symlink_metadata(&path).unwrap();
            let content = if info.is_dir() {
                let entries = fs::read_dir(&path).unwrap();
                open.extend(entries.map(|entry| entry.unwrap().path()));
                Vec::new()
            } else if info.is_symlink() {
                fs::read_link(&path).unwrap().as_os_str().as_bytes().into()
            } else {
                fs::read(&path).unwrap()
            };
            // The runtime root itself changes when the copy is made.
            let times = if name == Path::new("rt") {
                (0, 0)
            } else {
                (info.mtime(), info.mtime_nsec())
            };
            found.insert(name, (info.mode(), times.0, times.1, content));
        }
        found
    }
}

/// A job whose worker is `worker`, which waits, and a run whose Controller is this process.
fn busy(worker: &Proc) -> Json {
    let process = |pid: i32| -> Json {
        let found = capture_worker_process(Path::new("/proc"), pid).to_dict();
        serde_json::from_str(&dumps(&found).unwrap()).unwrap()
    };
    let waiting = json!({
        "state": "WAITING", "since": "2026-01-02T03:00:05Z", "turns": 1, "owned_processes": [],
        "waiting_on": {"tasks": [{"task_id": "t", "description": "d"}], "wakeups": [],
                       "command_lifecycles": []},
    });
    let run = json!({
        "schema_version": 1, "run_id": "c23b-r", "command": "run", "target_repo": "$root/repo",
        "state": "running", "started_at": "2026-01-02T03:00:00Z", "exit_code": null,
        "controller_process": process(std::process::id() as i32),
    });
    let started = json!({"at": "2026-01-02T03:00:01Z", "event": "run_started", "run_id": "c23b-r"});
    json!({
        "policy": true,
        "records": {
            "c23b-a": {"base": "launched", "set": {
                "worker_process": {"json": process(worker.pid())}, "worker_state": {"json": waiting},
            }},
            "c23b-b": {"base": "planned"},
            "c23b-c": {"base": "completed"},
        },
        "files": {
            "rt/runs/c23b-r.json": run,
            "rt/runs/c23b-r/events.jsonl": format!("{started}\n"),
            "rt/jobs/c23b-d.json": "{",
        },
    })
}

#[test]
fn the_commands_that_look_change_nothing_and_take_no_lock() {
    let worker = sleeper();
    let scene = Scene::new(&busy(&worker));
    let before = scene.files();
    let ticks = stat(worker.pid()).unwrap().2;
    // Another Controller works on the target meanwhile.
    let lock = acquire_lifecycle_lock(&scene.path("repo")).unwrap();
    let commands: [&[&str]; 8] = [
        &["status"],
        &["--json", "status"],
        &["inspect", "repo"],
        &["--json", "inspect", "repo"],
        &["explain", "repo"],
        &["--json", "explain", "repo"],
        &["follow", "--job", "c23b-none", "repo"],
        &["follow", "--run", "c23b-none", "repo"],
    ];
    for args in commands {
        let done = scene.run(args);
        let problem = String::from_utf8_lossy(&done.stderr);
        let expected = if args[0] == "follow" { 20 } else { 0 };
        assert_eq!(done.status.code(), Some(expected), "{args:?}: {problem}");
        assert_eq!(scene.files(), before, "{args:?}");
    }

    // A follow of what runs, which a Ctrl-C ends.
    for args in [&["follow", "repo"][..], &["--json", "follow", "repo"]] {
        let out = scene.0.path().join("out");
        let file = fs::File::create(&out).unwrap();
        let mut follow = Proc(scene.command(args).stdout(file).spawn().unwrap());
        wait_until("the first event", || {
            fs::read_to_string(&out).unwrap().contains("c23b-r")
        });
        let interrupt = Command::new("kill")
            .args(["-INT", &follow.pid().to_string()])
            .status();
        assert!(interrupt.unwrap().success());
        assert_eq!(follow.wait().unwrap().code(), Some(0), "{args:?}");
        assert_eq!(scene.files(), before, "{args:?}");
    }
    drop(lock);

    let (state, _, now) = stat(worker.pid()).unwrap();
    assert_eq!((state.as_str(), now), ("S", ticks));
}

/// With a lock that somebody holds nothing is done, and a job that runs keeps its record.
#[test]
fn a_resume_leaves_a_job_that_runs_and_a_target_that_is_held() {
    let worker = sleeper();
    let scene = Scene::new(&busy(&worker));
    fs::remove_file(scene.path("rt/jobs/c23b-d.json")).unwrap();
    let before = scene.files();
    let jobs = |files: &BTreeMap<PathBuf, _>| -> Vec<(PathBuf, Vec<u8>)> {
        let records = files
            .iter()
            .filter(|(name, _): &(&PathBuf, &(_, _, _, Vec<u8>))| {
                name.starts_with("rt/jobs") && name.extension().is_some_and(|end| end == "json")
            });
        records
            .map(|(name, file)| (name.clone(), file.3.clone()))
            .collect()
    };
    let lock = acquire_lifecycle_lock(&scene.path("repo")).unwrap();
    for args in [
        &["resume", "repo"][..],
        &["resume", "--abandon", "c23b-b", "repo"],
    ] {
        let done = scene.run(args);
        assert_eq!(done.status.code(), Some(45), "{args:?}");
        assert_eq!(jobs(&scene.files()), jobs(&before), "{args:?}");
    }
    drop(lock);

    let done = scene.run(&["resume", "--abandon", "c23b-a", "repo"]);
    assert_eq!(done.status.code(), Some(45));
    let after = jobs(&scene.files());
    assert_eq!(after, jobs(&before));
    assert_eq!(stat(worker.pid()).unwrap().0, "S");
}
