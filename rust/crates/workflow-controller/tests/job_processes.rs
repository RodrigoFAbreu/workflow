//! The one rule for what is a job's, as a table: the kind of the record, the state of its recorded leader, of its
//! anchor and of its other processes, and what `resume`, `resume --abandon` and the same with
//! `--acknowledge-unverifiable-worker` do then. The processes are real. The ones that are not the job's carry no
//! mark and stand for another program of the same user: no cell gives them a signal.

mod own_home;
mod processes;
mod scratch_repo;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::process::CommandExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use own_home::OwnHome;
use processes::{has_started, is_zombie, stat, wait_until, Proc};
use scratch_repo::Folder;
use serde_json::{json, Value as Json};
use workflow_controller::errors::ErrorKind;
use workflow_controller::job::{
    self, JobError, JobProcesses, Processes, Resuming, Site, Supervising,
};
use workflow_controller::pynum::Num;
use workflow_controller::value::{dumps, Value};
use workflow_controller::worker::{
    capture_worker_process, read_process_context, OwnedProcess, OWNERSHIP_VAR,
};
use workflow_core::clock::FixedClock;
use workflow_core::pyfmt::conv::PyInt;
use workflow_platform::process::Interrupts;

const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import job_resume_wrappers as jobs
os.umask(0o022)
jobs.Scene(Path.cwd() / "scene", {}, json.loads(sys.argv[2]), None)
"#;

/// The member of a group. It makes its `environ` unreadable, or not, and goes on.
const MEMBER: &str = r#"
import ctypes, sys, time
if sys.argv[1] == "unreadable":
    ctypes.CDLL(None).prctl(4, 0)  # PR_SET_DUMPABLE
time.sleep(60)
"#;

/// A number that no process has.
const FREE: i32 = 4_194_400;

/// A leader and a member of its group, both children of a tracer, which holds the member back at its exit: until the
/// file of the second argument is there, or for a while.
const SLOW_GROUP: &str = r#"
import ctypes, os, sys, time
libc = ctypes.CDLL(None, use_errno=True)
libc.ptrace.argtypes = [ctypes.c_long, ctypes.c_long, ctypes.c_void_p, ctypes.c_void_p]
leader = os.fork()
if not leader:
    os.setpgid(0, 0)
    time.sleep(60)
    os._exit(0)
os.setpgid(leader, leader)
member = os.fork()
if not member:
    time.sleep(60)
    os._exit(0)
os.setpgid(member, leader)
if libc.ptrace(0x4206, member, None, 0x40):  # PTRACE_SEIZE, PTRACE_O_TRACEEXIT
    sys.exit(f"ptrace: {os.strerror(ctypes.get_errno())}")
with open(sys.argv[1] + ".new", "w") as said:
    said.write(f"{leader} {member}")
os.rename(sys.argv[1] + ".new", sys.argv[1])
os.waitpid(leader, 0)
os.waitpid(member, 0)
if sys.argv[2:]:
    limit = time.monotonic() + 60
    while not os.path.exists(sys.argv[2]) and time.monotonic() < limit:
        time.sleep(0.01)
else:
    time.sleep(0.4)
libc.ptrace(7, member, None, None)  # PTRACE_CONT
os.waitpid(member, 0)
"#;

/// A command closes the record, or it refuses with exit 45.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Ok,
    R,
}
use End::{Ok as O, R};

/// `worker` and `anchor` name a state of [`Scene::recorded`], `others` the job's other processes. `results` are
/// those of `resume`, `--abandon` and `--abandon` with the flag. `ends` are the commands that end the job's own
/// processes. A cell `by_hand` is closed after the command that the refusal names.
#[derive(Clone, Debug)]
struct Cell {
    kinds: &'static [&'static str],
    worker: &'static str,
    others: &'static str,
    anchor: &'static str,
    results: [End; 3],
    ends: &'static [usize],
    by_hand: bool,
}

impl Cell {
    /// The name that Python's `tests/test_job_processes.py` has for it.
    fn id(&self, kind: &str) -> String {
        let kind = match kind {
            "functional" => "tester",
            "worker" => "codex",
            "launched" => "claude",
            kind => kind,
        };
        let Cell {
            worker,
            others,
            anchor,
            results,
            ends,
            by_hand,
            ..
        } = self;
        let results = results
            .map(|end| if end == O { "closes" } else { "refuses" })
            .join("/");
        let ends: Vec<String> = ends.iter().map(usize::to_string).collect();
        let ends = ends.join(",");
        format!("{kind} | {worker} | {others} | {anchor} | {results} | {ends} | {by_hand}")
    }
}

const ALL: &[&str] = &["review", "functional", "worker", "launched"];
/// The plain `--abandon` of these does what `resume` does.
const REVIEWS: &[&str] = &["review", "functional"];
const CODEX: &[&str] = &["worker"];
/// A Claude worker is followed, and never ended by `resume`.
const CLAUDE: &[&str] = &["launched"];
/// `resume` ends what is the job's.
const ENDED: [&str; 3] = ["review", "functional", "worker"];
/// The recorded leader is there. It leads its own group, whatever the record says.
const LED: [&str; 6] = [
    "runs",
    "runs and no pgid",
    "runs, with another pgid in the record",
    "a zombie",
    "a zombie and no pgid",
    "a zombie, with another pgid in the record",
];

fn cells() -> Vec<Cell> {
    let mut cells = Vec::new();
    let mut add = |kinds, worker, others, anchor, results, ends, by_hand| {
        cells.push(Cell {
            kinds,
            worker,
            others,
            anchor,
            results,
            ends,
            by_hand,
        });
    };
    // The recorded number is another program's, or nobody's.
    for state in [
        "gone",
        "its number is free and no start time",
        "gone, with a zombie in its group",
        "its number is used again",
        "its number is used again, with a group",
        "its number is used again, with an unreadable group",
        "another boot",
        "another boot, with a group",
        "another boot, with an unreadable group",
        "another boot and the same start time",
        "its number is used again and no pgid",
    ] {
        add(ALL, state, "none", "none", [O, O, O], &[], false);
    }
    // The leader has ended, and a member of its group has no mark that can be read.
    for state in [
        "gone, with a group",
        "gone, with an unreadable group",
        "gone, with a group and no start time",
        "gone, with a group and no pgid",
    ] {
        add(ALL, state, "none", "none", [R, R, O], &[], false);
    }
    // It cannot be decided.
    for state in [
        "no start time",
        "another pid namespace",
        "another host",
        "no boot id and the same start time",
        "a string",
        "no number",
        "a foreign /proc",
        "gone, with a group and no boot id",
    ] {
        add(ALL, state, "none", "none", [R, R, O], &[], false);
    }
    // It is the job's.
    for state in LED {
        add(REVIEWS, state, "none", "none", [O, O, R], &[0, 1], false);
        add(CODEX, state, "none", "none", [O, R, R], &[0], false);
    }
    add(REVIEWS, "gone", "marked", "none", [O, O, R], &[0, 1], false);
    add(CODEX, "gone", "marked", "none", [O, R, R], &[0], false);
    add(
        REVIEWS,
        "gone, with a marked group",
        "none",
        "none",
        [O, O, R],
        &[0, 1],
        false,
    );
    add(
        CODEX,
        "gone, with a marked group",
        "none",
        "none",
        [O, R, R],
        &[0],
        false,
    );
    // What is the job's is ended, and then what cannot be decided is refused.
    for state in [
        "no start time",
        "gone, with a group",
        "gone, with an unreadable group",
    ] {
        add(REVIEWS, state, "marked", "none", [R, R, R], &[0, 1], false);
        add(CODEX, state, "marked", "none", [R, R, R], &[0], false);
    }
    // The recorded other processes.
    add(CODEX, "gone", "named", "none", [O, R, R], &[0], false);
    for kinds in [CODEX, CLAUDE] {
        add(
            kinds,
            "gone",
            "named without a start time",
            "none",
            [R, R, O],
            &[],
            false,
        );
        add(
            kinds,
            "another boot",
            "named",
            "none",
            [O, O, O],
            &[],
            false,
        );
        add(
            kinds,
            "another pid namespace",
            "named",
            "none",
            [R, R, O],
            &[],
            false,
        );
    }
    // The processes of a Claude worker end by themselves or by hand.
    for state in [
        "gone",
        "gone, with a group",
        "gone, with an unreadable group",
    ] {
        add(CLAUDE, state, "marked", "none", [R, R, R], &[], true);
    }
    add(
        CLAUDE,
        "gone, with a marked group",
        "none",
        "none",
        [R, R, R],
        &[],
        true,
    );
    add(CLAUDE, "gone", "named", "none", [R, R, R], &[], true);
    for state in LED
        .into_iter()
        .filter(|state| state.starts_with("a zombie"))
    {
        add(CLAUDE, state, "none", "none", [R, R, R], &[], true);
    }
    add(
        CLAUDE,
        "no start time",
        "marked",
        "none",
        [R, R, R],
        &[],
        true,
    );
    // The stdin anchor.
    let (again, other) = (
        "its number is used again",
        "another boot and the same start time",
    );
    add(CLAUDE, "gone", "none", "runs", [O, O, O], &[], false);
    for state in [
        "its number is used again, with a group",
        "another boot, with a group",
        "gone, with a zombie in its group",
    ] {
        add(CLAUDE, state, "none", "runs", [O, O, O], &[], false);
    }
    for state in ["gone, with a group", "gone, with an unreadable group"] {
        add(CLAUDE, state, "none", "runs", [R, R, O], &[], false);
    }
    add(CLAUDE, other, "none", again, [O, O, O], &[], false);
    for anchor in ["no start time", "no number", "a string"] {
        add(CLAUDE, "gone", "none", anchor, [R, R, O], &[], false);
    }
    add(
        CLAUDE,
        "a foreign /proc",
        "none",
        "runs",
        [R, R, O],
        &[],
        false,
    );
    add(
        CLAUDE,
        "another pid namespace",
        "none",
        again,
        [R, R, O],
        &[],
        false,
    );
    // The Controller was lost before it recorded the worker.
    for anchor in ["none", "gone", again] {
        add(CLAUDE, "none", "none", anchor, [O, O, O], &[], false);
    }
    for anchor in ["no start time", "no number", "a string"] {
        add(CLAUDE, "none", "none", anchor, [R, R, O], &[], false);
    }
    // A worker that surely is the job's, and that cannot be followed.
    for anchor in [
        "none",
        "gone",
        again,
        "no start time",
        "no number",
        "a string",
    ] {
        add(CLAUDE, "runs", "none", anchor, [R, R, R], &[], true);
    }
    for state in ["runs and no pgid", "runs, with another pgid in the record"] {
        add(CLAUDE, state, "none", "none", [R, R, R], &[], true);
    }
    cells
}

/// One test at a time: a child that another thread starts holds a copy of a lock's descriptor until its `exec`.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

fn runs(pid: i32) -> bool {
    stat(pid).is_some() && !is_zombie(pid)
}

/// Its group is ended at the end.
struct Group(Proc);

impl Drop for Group {
    fn drop(&mut self) {
        let group = format!("-{}", self.0.pid());
        let kill = ["-KILL", "--", &group];
        let _ = Command::new("kill")
            .args(kill)
            .stderr(Stdio::null())
            .status();
    }
}

struct Scene {
    folder: Folder,
    kind: &'static str,
    /// The record as the builder made it.
    record: Json,
    started: Vec<Group>,
    /// The job's processes, and another program's.
    own: Vec<i32>,
    foreign: Vec<i32>,
    anchors: Vec<i32>,
    /// Zombie leaders, whose group is the job's.
    leaders: Vec<i32>,
    is_foreign_proc: bool,
}

impl Scene {
    fn new(kind: &'static str) -> Scene {
        let folder = Folder::new();
        let run = json!({"records": {"a": {"base": kind, "set": {
            "ownership_tag": "$tag-a", "worker_state": {"state": "RUNNING", "since": "2026-01-02T03:00:05Z"},
        }}}, "sh": "mkdir -p rt/worker/a/codex-home rt/worker/a/tree
            echo '{\"tokens\": \"new\"}' > rt/worker/a/codex-home/auth.json",
        "flow": {"reconcile": [{"result": {
            "class": "no_progress", "to": {"phase": "PLANNING", "state_identity": "sha256:aa"},
        }}]}});
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let done = Command::new("python3")
            .args(["-B", "-c", BUILD])
            .arg(adapters.join("../../parity/components/controller/adapters"))
            .arg(run.to_string())
            .current_dir(folder.path())
            .own_home(folder.path())
            .output()
            .unwrap();
        assert!(
            done.status.success(),
            "{}",
            String::from_utf8_lossy(&done.stderr)
        );
        let file = folder.path().join("scene/rt/jobs/a.json");
        let mut record: Json = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        if REVIEWS.contains(&kind) {
            record.as_object_mut().unwrap().remove("worker_state");
        }
        let scene = Scene {
            folder,
            kind,
            record,
            started: Vec::new(),
            own: Vec::new(),
            foreign: Vec::new(),
            anchors: Vec::new(),
            leaders: Vec::new(),
            is_foreign_proc: false,
        };
        // In this `/proc` our number is another process's.
        fs::create_dir(scene.path("proc")).unwrap();
        std::os::unix::fs::symlink("1", scene.path("proc/self")).unwrap();
        scene.shell("cp -a . ../kept");
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join("scene").join(name)
    }

    fn shell(&self, script: &str) {
        let mut shell = Command::new("sh");
        let done = shell
            .args(["-c", script])
            .current_dir(self.path(""))
            .status();
        assert!(done.unwrap().success());
    }

    /// A process group as `state` names it, its leader ended when that says `gone`: the leader's number and the
    /// member's. An unreadable member carries the mark, which nobody can read.
    fn start_group(&mut self, state: &str) -> (i32, i32) {
        let is_gone = state.starts_with("gone");
        let is_hidden = state.contains("unreadable");
        let tag = self.record["ownership_tag"].as_str().unwrap().to_owned();
        let mark = (is_hidden || state.contains("marked")).then_some(tag.as_str());
        let set = mark.map_or(String::new(), |tag| format!("{OWNERSHIP_VAR}={tag} "));
        let kind = if is_hidden { "unreadable" } else { "readable" };
        let then = if is_gone {
            "exec true"
        } else {
            "exec sleep 60"
        };
        let member = self.path("member.py");
        fs::write(&member, MEMBER).unwrap();
        let script = format!("{set}python3 -B '{}' {kind} & {then}", member.display());
        let group = self.start(&script, false);
        if is_gone {
            self.started.last_mut().unwrap().0.wait().unwrap();
        } else {
            wait_until("the leader runs", || has_started(group, "sleep", None));
        }
        let member = member_of(group);
        wait_until("the member is ready", || {
            if is_hidden {
                return runs(member) && fs::read(format!("/proc/{member}/environ")).is_err();
            }
            has_started(member, "python", mark)
        });
        (group, member)
    }

    fn start(&mut self, script: &str, is_marked: bool) -> i32 {
        // A runner that ignores the signal would hand that on.
        let mut command = Command::new("env");
        command.args(["--default-signal=TERM", "sh", "-c", script]);
        command
            .process_group(0)
            .stdin(Stdio::null())
            .current_dir(self.path(""));
        command.stdout(Stdio::null()).env_remove(OWNERSHIP_VAR);
        if is_marked {
            command.env(
                OWNERSHIP_VAR,
                self.record["ownership_tag"].as_str().unwrap(),
            );
        }
        let started = Proc(command.spawn().unwrap());
        let pid = started.pid();
        self.started.push(Group(started));
        pid
    }

    /// A process that runs its last program, and has the job's mark or none.
    fn start_sleep(&mut self, is_marked: bool) -> i32 {
        let pid = self.start("exec sleep 60", is_marked);
        let mark = self.record["ownership_tag"].as_str().filter(|_| is_marked);
        wait_until("the process runs", || has_started(pid, "sleep", mark));
        pid
    }

    fn block(pid: i32) -> Json {
        let process = capture_worker_process(Path::new("/proc"), pid).to_dict();
        serde_json::from_str(&dumps(&process).unwrap()).unwrap()
    }

    /// The block of a recorded process in `state`.
    fn recorded(&mut self, state: &str, is_anchor: bool) -> Json {
        let mut nobody = Self::block(std::process::id().try_into().unwrap());
        nobody["start_ticks"] = json!(1);
        let mut number = |pid: i32| {
            nobody["pid"] = json!(pid);
            nobody["pgid"] = json!(pid);
            nobody.clone()
        };
        match state {
            "none" => return Json::Null,
            "a string" => return json!("damaged"),
            "gone" => return number(FREE),
            "its number is free and no start time" => {
                let mut block = number(FREE);
                block["start_ticks"] = Json::Null;
                return block;
            }
            "gone, with a zombie in its group" => {
                let group = self.start_sleep(false);
                let mut member = Command::new("true");
                let member = Proc(member.process_group(group).spawn().unwrap());
                wait_until("a zombie", || is_zombie(member.pid()));
                self.started.push(Group(member));
                let leader = self.started.len() - 2;
                self.started[leader].0.kill().unwrap();
                self.started[leader].0.wait().unwrap();
                return number(group);
            }
            state if state.contains("group") => {
                let mut block = number(FREE);
                let (group, member) = self.start_group(state);
                match state.contains("marked") {
                    true => self.own.push(member),
                    false => self.foreign.push(member),
                }
                if !state.starts_with("gone") {
                    self.foreign.push(group);
                }
                block["pid"] = json!(group);
                block["pgid"] = json!(group);
                if state.contains("boot") {
                    block["boot_id"] = json!("00000000-0000-0000-0000-000000000000");
                }
                if state.contains("no start time") {
                    block["start_ticks"] = Json::Null;
                }
                if state.contains("no pgid") {
                    block["pgid"] = Json::Null;
                }
                if state.contains("no boot id") {
                    block["boot_id"] = Json::Null;
                }
                return block;
            }
            state if state.starts_with("runs") || state == "a foreign /proc" => {
                let pid = self.start_sleep(false);
                let mut block = Self::block(pid);
                match state {
                    "a foreign /proc" => {
                        self.is_foreign_proc = true;
                        self.foreign.push(pid);
                    }
                    _ if is_anchor => self.anchors.push(pid),
                    _ => self.own.push(pid),
                }
                self.set_other_number(state, &mut block);
                return block;
            }
            state if state.starts_with("a zombie") => {
                let group = self.start("sleep 60 & exec sleep 0.2", false);
                let mut block = Self::block(group);
                wait_until("the end of the leader", || is_zombie(group));
                let member = member_of(group);
                wait_until("the member runs", || has_started(member, "sleep", None));
                self.own.push(member);
                self.leaders.push(group);
                self.set_other_number(state, &mut block);
                return block;
            }
            _ => {}
        }
        let pid = self.start_sleep(false);
        self.foreign.push(pid);
        let mut block = Self::block(pid);
        let other = json!("00000000-0000-0000-0000-000000000000");
        let changes = match state {
            "no start time" => vec![("start_ticks", Json::Null)],
            "its number is used again" => vec![("start_ticks", json!(1))],
            "its number is used again and no pgid" => {
                vec![("start_ticks", json!(1)), ("pgid", Json::Null)]
            }
            "another boot" => vec![("boot_id", other), ("start_ticks", json!(1))],
            "another boot and the same start time" => vec![("boot_id", other)],
            "another pid namespace" => vec![("pid_namespace", json!("pid:[4026539999]"))],
            "another host" => vec![("boot_id", other), ("hostname", json!("elsewhere"))],
            "no boot id and the same start time" => vec![("boot_id", Json::Null)],
            "no number" => vec![("pid", json!("x"))],
            state => panic!("{state}"),
        };
        for (key, value) in changes {
            block[key] = value;
        }
        block
    }

    /// What the record says of the group of a leader that is there.
    fn set_other_number(&mut self, state: &str, block: &mut Json) {
        if state.contains("no pgid") {
            block["pgid"] = Json::Null;
        }
        if state.contains("another pgid") {
            let other = self.start_sleep(false);
            self.foreign.push(other);
            block["pgid"] = json!(other);
        }
    }

    /// The leader and the member of a group. The member needs 0.4 s to go away after its SIGKILL.
    fn start_slow_group(&mut self) -> (i32, i32) {
        self.start_traced("exec python3 -B slow.py slow")
    }

    /// The same, but the member goes away only after the file `go` is there.
    fn start_held_group(&mut self) -> (i32, i32) {
        self.start_traced("exec python3 -B slow.py slow go")
    }

    fn start_traced(&mut self, line: &str) -> (i32, i32) {
        let said = self.path("slow");
        let _ = fs::remove_file(&said);
        fs::write(self.path("slow.py"), SLOW_GROUP).unwrap();
        self.start(line, false);
        wait_until("the slow group", || said.exists());
        let said = fs::read_to_string(said).unwrap();
        let (leader, member) = said.split_once(' ').unwrap();
        (leader.parse().unwrap(), member.parse().unwrap())
    }

    fn record_worker(&self, block: Json) {
        let file = self.path("rt/jobs/a.json");
        let mut record: Json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        record["worker_process"] = block;
        fs::write(file, record.to_string()).unwrap();
    }

    fn write(&mut self, cell: &Cell) {
        self.started.clear();
        self.own.clear();
        self.foreign.clear();
        self.anchors.clear();
        self.leaders.clear();
        self.is_foreign_proc = false;
        self.shell("find . -mindepth 1 -delete; cp -a ../kept/. .");
        let mut record = self.record.clone();
        record["worker_process"] = self.recorded(cell.worker, false);
        let mut named = json!([]);
        if cell.others != "none" {
            let pid = self.start_sleep(cell.others == "marked");
            let is_doubtful = ["boot", "namespace"]
                .iter()
                .any(|word| cell.worker.contains(word))
                || cell.others.contains("without a start");
            match is_doubtful {
                true => self.foreign.push(pid),
                false => self.own.push(pid),
            }
            let mut ticks = Self::block(pid)["start_ticks"].clone();
            if cell.others.contains("without a start") {
                ticks = Json::Null;
            }
            if cell.others != "marked" {
                named = json!([{"pid": pid, "start_ticks": ticks, "source": "adopted", "cmdline": "sleep"}]);
            }
        }
        if !REVIEWS.contains(&self.kind) {
            record["worker_state"]["owned_processes"] = named;
        }
        if self.kind == "launched" {
            record["worker_anchor"] = self.recorded(cell.anchor, true);
            let out = |name: &str| {
                fs::write(self.path(name), "").unwrap();
                self.path(name)
            };
            record["worker_streams"] =
                json!({"stdout_path": out("stdout"), "stderr_path": out("stderr")});
        }
        fs::write(self.path("rt/jobs/a.json"), record.to_string()).unwrap();
    }

    /// The result of the command, and the text of its refusal.
    fn command(&self, number: usize) -> (End, String) {
        let foreign = self.path("proc");
        let processes = match self.is_foreign_proc {
            true => Processes::new(&foreign, read_process_context()),
            false => Processes::system(),
        };
        let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
        let resuming = Resuming {
            on: Supervising {
                runtime_root: &self.path("rt"),
                root: &self.path("repo"),
                generation: Some(&Value::int(5)),
                processes: &processes,
                drain_detach_seconds: Some(Num::from(0.3)),
                clock: &clock,
                now: || 1_767_323_045.0,
                interrupts: &Interrupts::never(),
            },
            drift: None,
        };
        let ended = match number {
            0 => resuming.resume().map(|mut ended| ended.remove(0)),
            _ => resuming.abandon(OsStr::new("a"), number == 2),
        };
        match ended {
            Ok(record) => match record
                .get("resume_marked")
                .and_then(|mark| mark.get("reason"))
            {
                Some(Value::Str(reason)) => (R, reason.clone()),
                _ => (O, String::new()),
            },
            Err(JobError::Refused(error)) => {
                let kinds = [
                    ErrorKind::LifecycleWorkerActiveError,
                    ErrorKind::LifecycleWorkerUnverifiableError,
                    ErrorKind::OwnedWorkDetachedError,
                ];
                assert!(kinds.contains(&error.kind), "{error}");
                (R, error.message.clone())
            }
            Err(error) => panic!("{error:?}"),
        }
    }

    fn is_closed(&self) -> bool {
        let record = job::read_job_record(&self.path("rt/jobs/a.json")).unwrap();
        let status = record.get("status").cloned();
        let ends = job::TERMINAL_STATUSES.map(|end| Some(Value::Str(end.to_owned())));
        ends.contains(&status)
    }

    /// `resume` closes the record, or the flag does after it.
    fn assert_can_be_closed(&self, name: &str) {
        if self.command(0).0 != O {
            assert_eq!(self.command(2).0, O, "{name}");
        }
    }

    fn check(&mut self, cell: &Cell) {
        for (number, expected) in cell.results.into_iter().enumerate() {
            self.write(cell);
            let began = Instant::now();
            let limit = Limit::start(cell.id(self.kind));
            let (result, text) = self.command(number);
            drop(limit);
            let name = format!("{}, command {number}: {text}", cell.id(self.kind));
            assert_eq!(result, expected, "{name}");
            assert!(began.elapsed() < Duration::from_secs(5), "{name}");
            assert!(self.foreign.iter().all(|pid| runs(*pid)), "{name}");
            let is_ended = cell.ends.contains(&number);
            assert!(self.own.iter().all(|pid| runs(*pid) != is_ended), "{name}");
            assert_eq!(self.is_closed(), result == O, "{name}");
            if REVIEWS.contains(&self.kind) && number == 2 && cell.results == [R, R, O] {
                let record = fs::read_to_string(self.path("rt/jobs/a.json")).unwrap();
                let told = "its processes are gone or that what still runs is not the job's";
                assert!(record.contains(told), "{name}: {record}");
            }
            if let (false, Some((before, _))) = (
                self.foreign.is_empty(),
                text.split_once("They get no signal"),
            ) {
                let members: Vec<String> = self.foreign.iter().map(i32::to_string).collect();
                assert!(
                    before.contains(&format!("process(es) {} ", members.join(", "))),
                    "{name}"
                );
            }
            let kills: Vec<&str> = text
                .split('`')
                .filter(|part| part.starts_with("kill "))
                .collect();
            let numbers = kills.iter().flat_map(|kill| kill.split(' ').skip(1));
            let mut allowed = vec!["-TERM".to_owned(), "--".to_owned()];
            allowed.extend(self.own.iter().map(i32::to_string));
            allowed.extend(
                self.own
                    .iter()
                    .chain(&self.leaders)
                    .map(|pid| format!("-{pid}")),
            );
            assert!(
                numbers
                    .into_iter()
                    .all(|number| allowed.iter().any(|it| it == number)),
                "{name}"
            );
            if result == R && ["no start time", "no number", "a string"].contains(&cell.anchor) {
                let told = match cell.worker == "runs" {
                    true => "in which the anchor ends itself",
                    false => "ends itself within 60 s",
                };
                assert!(text.contains(told), "{name}");
            }
            if self.kind == "launched" && cell.worker.starts_with("a zombie") && number > 0 {
                let told = format!(
                    "running process(es) {} are in its process group",
                    self.own[0]
                );
                assert!(text.contains(&told), "{name}");
                assert!(
                    text.contains("itself waits for them, for at most the drain bound"),
                    "{name}"
                );
                assert!(!text.contains("good work"), "{name}");
            }
            if result == O {
                continue;
            }
            assert!(self.anchors.iter().all(|pid| runs(*pid)), "{name}");
            if cell.results.contains(&O) {
                let closing = match cell.results[2] {
                    O => "--acknowledge-unverifiable-worker",
                    R => "resume ",
                };
                assert!(text.contains(closing), "{name}");
            }
            if cell.by_hand && number > 0 {
                let [kill] = kills[..] else { panic!("{name}") };
                let done = Command::new("bash").args(["-c", kill]).status().unwrap();
                assert!(done.success(), "{name}");
                wait_until("the end by hand", || !self.own.iter().any(|pid| runs(*pid)));
                self.assert_can_be_closed(&name);
            } else if number == 2 && cell.ends.contains(&0) {
                self.assert_can_be_closed(&name);
            } else if cell.worker.starts_with("gone, with")
                && cell.others == "none"
                && !cell.by_hand
            {
                // When the member has ended, the plain command closes the record.
                if let [member] = self.foreign[..] {
                    let told = format!(
                        "running process(es) {member} have the number of its process group"
                    );
                    assert!(text.contains(&told), "{name}");
                    let done = Command::new("kill")
                        .args(["-KILL", &member.to_string()])
                        .status();
                    assert!(done.unwrap().success());
                    wait_until("the end of the member", || !runs(member));
                    assert_eq!(self.command(0).0, O, "{name}");
                }
            }
        }
    }
}

/// Ends the test program when a command waits for what does not end: a thread cannot be ended from outside.
struct Limit {
    _ends: Sender<()>,
}

impl Limit {
    fn start(cell: String) -> Limit {
        let (sender, done) = channel::<()>();
        std::thread::spawn(move || {
            if done.recv_timeout(Duration::from_secs(20)) == Err(RecvTimeoutError::Timeout) {
                eprintln!("FAILED: {cell}: a command did not end within 20 s");
                std::process::exit(1);
            }
        });
        Limit { _ends: sender }
    }
}

/// The member of `group` that is not its leader.
fn member_of(group: i32) -> i32 {
    wait_until("the member has started", || members_of(group).len() == 1);
    members_of(group)[0]
}

fn members_of(group: i32) -> Vec<i32> {
    let names = fs::read_dir("/proc")
        .unwrap()
        .map(|entry| entry.unwrap().file_name());
    let pids = names.filter_map(|name| name.to_str()?.parse::<i32>().ok());
    let is_member = |pid: &i32| *pid != group && stat(*pid).is_some_and(|(_, of, _)| of == group);
    pids.filter(is_member).collect()
}

fn check_kind(kind: &'static str) {
    let _alone = alone();
    let mut scene = Scene::new(kind);
    let mut failed = Vec::new();
    for cell in cells().iter().filter(|cell| cell.kinds.contains(&kind)) {
        println!("cell {}", cell.id(kind));
        if catch_unwind(AssertUnwindSafe(|| scene.check(cell))).is_err() {
            failed.push(cell.id(kind));
        }
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

#[test]
fn the_processes_of_a_review() {
    check_kind("review");
}

#[test]
fn the_processes_of_a_tester() {
    check_kind("functional");
}

#[test]
fn the_processes_of_a_codex_worker() {
    check_kind("worker");
}

#[test]
fn the_processes_of_a_claude_worker() {
    check_kind("launched");
}

fn bare(kind: &'static [&'static str], worker: &'static str) -> Cell {
    Cell {
        kinds: kind,
        worker,
        others: "none",
        anchor: "none",
        results: [R, R, R],
        ends: &[],
        by_hand: false,
    }
}

#[test]
fn what_got_a_signal_is_the_jobs_until_it_has_gone() {
    let _alone = alone();
    for kind in ENDED {
        let mut scene = Scene::new(kind);
        scene.write(&bare(ALL, "none"));
        let (leader, member) = scene.start_slow_group();
        scene.record_worker(Scene::block(leader));
        let _limit = Limit::start(kind.to_owned());
        assert_eq!(scene.command(0), (O, String::new()), "{kind}");
        assert!(!runs(member), "{kind}");
    }
}

/// The mark of a process that exits is gone before the process is.
#[test]
fn a_marked_process_that_exits_is_the_jobs_although_its_mark_is_gone() {
    let _alone = alone();
    let mut scene = Scene::new("worker");
    scene.write(&bare(ALL, "none"));
    let (leader, member) = scene.start_slow_group();
    let ticks = Scene::block(member)["start_ticks"].as_i64().unwrap();
    let mut block = Scene::block(leader);
    block["start_ticks"] = json!(1);
    scene.record_worker(block);
    let done = Command::new("kill")
        .args(["-KILL", &leader.to_string()])
        .status();
    assert!(done.unwrap().success());
    wait_until("the end of the leader", || stat(leader).is_none());
    let record = job::read_job_record(&scene.path("rt/jobs/a.json")).unwrap();
    let is_first = std::cell::Cell::new(true);
    let marked = OwnedProcess {
        pid: PyInt::from_i64(member.into()),
        start_ticks: Value::int(ticks),
        source: Value::None,
        cmdline: Value::None,
    };
    let scan = |_: &Value| {
        Ok((
            if is_first.take() {
                vec![marked.clone()]
            } else {
                vec![]
            },
            true,
        ))
    };
    let processes = JobProcesses {
        on: &Processes::system(),
        scan: &scan,
        guidance: &|_| panic!("the group cannot be judged"),
    };
    let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
    let (root, runtime, interrupts) = (scene.path("repo"), scene.path("rt"), Interrupts::never());
    let site = Site::new(&root, &runtime, &clock, &interrupts);
    let _limit = Limit::start("a marked process that exits".to_owned());
    job::end_group(&record, &processes, &site).unwrap();
    assert!(!runs(member));
}

/// What got a signal is looked at before the record. Here the last member of the group ends within the look at the
/// record, after its liveness was judged: that look finds something undecided, which is over by then. Only when the
/// member was still seen before that look is there another one, which finds nothing.
#[test]
fn what_got_a_signal_is_looked_at_before_the_record() {
    let _alone = alone();
    let mut scene = Scene::new("worker");
    scene.write(&bare(ALL, "none"));
    let (leader, member) = scene.start_held_group();
    scene.record_worker(Scene::block(leader));
    let record = job::read_job_record(&scene.path("rt/jobs/a.json")).unwrap();
    let go = scene.path("go");
    let scans = std::cell::Cell::new(0);
    let scan = |_: &Value| {
        scans.set(scans.get() + 1);
        match scans.get() {
            // The first scan of the second look: the group got its signal.
            2 => wait_until("the end of the leader", || stat(leader).is_none()),
            // The second scan of it comes after the last question about the group.
            3 => {
                assert!(runs(member));
                fs::write(&go, "").unwrap();
                wait_until("the end of the member", || stat(member).is_none());
            }
            _ => {}
        }
        Ok((vec![], true))
    };
    let processes = JobProcesses {
        on: &Processes::system(),
        scan: &scan,
        guidance: &|_| Ok("a look at the record that is over".to_owned()),
    };
    let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
    let (root, runtime, interrupts) = (scene.path("repo"), scene.path("rt"), Interrupts::never());
    let site = Site::new(&root, &runtime, &clock, &interrupts);
    let _limit = Limit::start("the order of the looks".to_owned());
    let ended = job::end_group(&record, &processes, &site);
    assert!(ended.is_ok(), "{ended:?}");
    assert_eq!(scans.get(), 4);
}

#[test]
fn without_the_folder_the_plain_abandon_is_named() {
    let _alone = alone();
    for kind in ["review", "functional"] {
        let mut scene = Scene::new(kind);
        scene.write(&bare(ALL, "runs"));
        fs::rename(scene.path("repo"), scene.path("moved")).unwrap();
        let _limit = Limit::start(kind.to_owned());
        let (result, text) = scene.command(2);
        assert_eq!(result, R, "{kind}");
        let root = scene.path("repo");
        let told = format!(
            "`workflow-controller resume --abandon a {}` ends them",
            root.display()
        );
        assert!(text.contains(&told), "{kind}: {text}");
        assert_eq!(scene.command(1).0, O, "{kind}");
    }
}

#[test]
fn without_the_folder_a_group_that_cannot_be_judged_needs_the_word_of_the_operator() {
    let _alone = alone();
    let mut scene = Scene::new("worker");
    scene.write(&bare(ALL, "gone, with a group"));
    fs::rename(scene.path("repo"), scene.path("moved")).unwrap();
    let _limit = Limit::start("a group without the folder".to_owned());
    let (result, text) = scene.command(1);
    assert_eq!(result, R);
    let root = scene.path("repo");
    let told = format!(
        "run `workflow-controller resume --abandon a {}`",
        root.display()
    );
    assert!(text.contains(&told), "{text}");
    assert_eq!(scene.command(2).0, O);
    assert!(scene.foreign.iter().all(|pid| runs(*pid)));
}
