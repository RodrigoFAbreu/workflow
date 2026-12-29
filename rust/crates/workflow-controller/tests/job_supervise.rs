//! What a parity case cannot show of the supervision that a later Controller goes on with: real
//! workers and real holders of the locks, and a Ctrl-C at every point where it counts.

mod processes;

use std::fs;
use std::io::{BufRead, BufReader};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use serde_json::{json, Value as Json};
use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::job::{
    self, lock_lifecycle, supervisor_lock, JobError, Processes, Supervising,
};
use workflow_controller::pynum::Num;
use workflow_controller::value::{dumps, Value};
use workflow_controller::worker::{capture_worker_process, OWNERSHIP_VAR};
use workflow_core::clock::SystemClock;
use workflow_platform::process::Interrupts;

use processes::{has_started, is_zombie, start, stat, wait_until, Proc, Scratch};

const START: &str = concat!(
    r#"{"type":"system","subtype":"init","cwd":"/r","model":"fake","tools":[],"session_id":"s"}"#,
    "\n",
);
const RESULT: &str = concat!(
    r#"{"type":"result","subtype":"success","is_error":false,"terminal_reason":"completed","#,
    r#""stop_reason":"end_turn","result":"done","num_turns":1,"permission_denials":[],"#,
    r#""total_cost_usd":0.0,"duration_ms":1,"queued_turn_count":0,"session_id":"s"}"#,
    "\n",
);

/// A target with a job whose Controller is gone and whose worker runs.
struct Job {
    dir: Scratch,
    /// Its tag too. No other test has it: the Controller waits for every process with the tag of its job,
    /// and without one for those whose tag is empty.
    id: String,
    worker: Proc,
    /// It goes on after the request to end the session, and ends with the folder.
    _anchor: Proc,
}

impl Job {
    /// The worker writes its result when there is a file `go`, and ends once its session is over.
    /// It runs `before_end` first.
    fn new(before_end: &str) -> Job {
        let dir = Scratch::new();
        let path = |name: &str| dir.path().join(name);
        let id = dir.path().file_name().unwrap().to_str().unwrap().to_owned();
        let file = path(&format!("jobs/{id}.json"));
        fs::create_dir_all(path(&format!("jobs/{id}"))).unwrap();
        for (name, text) in [
            ("said", RESULT),
            ("stdout", START),
            ("stderr", ""),
            ("run", ""),
        ] {
            fs::write(path(name), text).unwrap();
        }
        let state = json!({
            "schema_version": 1, "active_work_item_id": null, "work_items": {"wi-1": {
                "work_item_id": "wi-1", "phase": "PLANNING", "governing_workflow_version": "2.2",
                "checkpoints": {"CP1": {"status": "PENDING"}},
            }},
        });
        fs::create_dir_all(path("docs/ai-workflow")).unwrap();
        let state_file = path("docs/ai-workflow/WORKFLOW_STATE.json");
        fs::write(state_file, state.to_string()).unwrap();
        // Whatever still runs ends with the folder.
        let script = format!(
            "cd \"$1\"; while [ -e run ] && [ ! -e go ]; do sleep 0.02; done; {before_end} \
             cat said >> stdout; \
             while [ -e run ] && ! grep -q ENDING \"$2\"; do sleep 0.02; done"
        );
        let root = dir.path().to_str().unwrap();
        let worker = start(
            &["/bin/sh", "-c", &script, "sh", root, file.to_str().unwrap()],
            0,
        );
        let script = "cd \"$1\"; trap : USR1; while [ -e run ]; do sleep 0.02; done";
        let anchor = start(&["/bin/sh", "-c", script, "sh", root], 0);
        let block = |process: &Proc| {
            let process = capture_worker_process(Path::new("/proc"), process.pid()).to_dict();
            serde_json::from_str::<Json>(&dumps(&process).unwrap()).unwrap()
        };
        let record = json!({
            "schema_version": 1, "job_id": id, "ownership_tag": id, "status": "LAUNCHED",
            "target_repo": root,
            "work_item_id": "wi-1", "selected_action": {"declined": false},
            "created_at": "2026-01-02T03:00:00Z", "worker_process": block(&worker),
            "worker_anchor": block(&anchor),
            "worker_state": {"state": "STARTING", "since": "2026-01-02T03:00:00Z"},
            "worker_streams": {"stdout_path": path("stdout"), "stderr_path": path("stderr")},
        });
        fs::write(file, record.to_string()).unwrap();
        Job {
            dir,
            id,
            worker,
            _anchor: anchor,
        }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn end_worker(&self) {
        fs::write(self.root().join("go"), "").unwrap();
    }

    fn file(&self) -> PathBuf {
        self.root().join(format!("jobs/{}.json", self.id))
    }

    fn record(&self) -> Json {
        let text = fs::read(self.file()).unwrap();
        serde_json::from_slice(&text).unwrap()
    }

    fn state(&self) -> (Json, Json) {
        let record = self.record();
        (
            record["status"].clone(),
            record["worker_state"]["state"].clone(),
        )
    }

    /// What a later Controller does.
    fn supervise(&self, seconds: Option<i64>, interrupts: &Interrupts) -> Result<(), JobError> {
        Supervising {
            runtime_root: self.root(),
            root: self.root(),
            generation: None,
            processes: &Processes::system(),
            drain_detach_seconds: seconds.map(Num::from),
            clock: &SystemClock,
            now: job::usage_now,
            interrupts,
        }
        .supervise_jobs()
    }

    /// Whether the supervisor lock can be taken now.
    fn is_free(&self) -> bool {
        let interrupts = Interrupts::never();
        supervisor_lock(self.root(), &self.id, &Value::None, "", &interrupts).is_ok()
    }

    fn worker_runs(&self) -> bool {
        stat(self.worker.pid()).is_some() && !is_zombie(self.worker.pid())
    }
}

/// Lets the worker end when it is dropped.
struct Go<'a>(&'a Job);

impl Drop for Go<'_> {
    fn drop(&mut self) {
        self.0.end_worker();
    }
}

fn refused(ended: Result<(), JobError>) -> ControllerError {
    match ended {
        Err(JobError::Refused(error)) => error,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_worker_is_followed_to_its_end_and_a_second_controller_is_refused() {
    let job = Job::new("");
    thread::scope(|scope| {
        // A failed assertion must end the first Controller too, or the scope waits for it.
        let _go = Go(&job);
        let first = scope.spawn(|| job.supervise(None, &Interrupts::never()));
        wait_until("the worker is followed", || job.state().1 == "RUNNING");
        assert!(!job.is_free());
        let error = refused(job.supervise(None, &Interrupts::never()));
        assert_eq!(error.kind, ErrorKind::LifecycleWorkerActiveError);
        assert!(error.message.ends_with("nothing was reconciled"));
        assert!(job.worker_runs() && job.state() == (json!("LAUNCHED"), json!("RUNNING")));
        job.end_worker();
        first.join().unwrap().unwrap();
    });
    assert_eq!(job.state(), (json!("COMPLETED"), json!("ENDED")));
    assert!(job.is_free());
    // There is nothing left to do.
    let done = job.record();
    job.supervise(None, &Interrupts::never()).unwrap();
    assert_eq!(job.record(), done);
}

/// Without the start time of the anchor its number can be another program's by now. It would get no
/// signal, and so the job would never end: nothing of it is followed, while the worker runs too.
#[test]
fn a_worker_whose_anchor_has_no_start_time_is_not_followed() {
    let job = Job::new("");
    let _go = Go(&job);
    let anchor = processes::sleeper();
    // It goes on to the end of its turn, and then waits for the end of its standard input.
    job.end_worker();
    let mut record = job.record();
    record["worker_anchor"] = json!({"pid": anchor.pid(), "start_ticks": null});
    fs::write(job.file(), record.to_string()).unwrap();
    let error = refused(job.supervise(Some(1), &Interrupts::never()));
    assert_eq!(error.kind, ErrorKind::LifecycleWorkerUnverifiableError);
    let (id, root, group) = (&job.id, job.root().display(), job.worker.pid());
    let head = format!(
        "job {id}'s stdin anchor (pid {}) was recorded without its start time: the process with that \
         number may be another program's and gets no signal, so the job was not followed and nothing was \
         reconciled. Its worker may still be doing good work: watch its log with `",
        anchor.pid()
    );
    assert!(error.message.starts_with(&head), "{error}");
    let tail = format!(
        "` and let its turn finish. It does not end by itself then, because its input stays open: when its \
         turn has finished, or to stop it now, end it (`kill -TERM -- -{group}`); then wait up to 60 s, in \
         which the anchor ends itself, and run `workflow-controller resume {root}`"
    );
    assert!(error.message.ends_with(&tail), "{error}");
    assert_eq!(job.record(), record);
    assert!(job.worker_runs() && job.is_free());
    assert!(stat(anchor.pid()).is_some() && !is_zombie(anchor.pid()));
}

/// The worker goes on, and the record stays as it is.
#[test]
fn a_record_whose_ownership_tag_is_no_text_is_refused() {
    let job = Job::new("");
    let _go = Go(&job);
    let mut record = job.record();
    record["ownership_tag"] = json!(17);
    fs::write(job.file(), record.to_string()).unwrap();
    match job.supervise(None, &Interrupts::never()) {
        Err(JobError::Raised(error)) => assert_eq!(error.class(), "AttributeError"),
        other => panic!("{other:?}"),
    }
    assert_eq!(job.record(), record);
    assert!(job.worker_runs() && job.is_free());
}

/// Also when the next Ctrl-C comes at once: nothing is left to do that it could cut short.
#[test]
fn a_ctrl_c_leaves_the_worker_alone_and_releases_the_lock() {
    let job = Job::new("");
    for at in 1..=8 {
        for fire in [vec![at], vec![at, at + 1, at + 2]] {
            let ended = job.supervise(None, &Interrupts::at_checks(&fire));
            assert!(
                matches!(ended, Err(JobError::Interrupted)),
                "{fire:?}: {ended:?}"
            );
            assert!(job.worker_runs() && job.is_free(), "{fire:?}");
            assert_eq!(job.state().0, "LAUNCHED");
        }
    }
    job.end_worker();
    job.supervise(None, &Interrupts::never()).unwrap();
    assert_eq!(job.state(), (json!("COMPLETED"), json!("ENDED")));
}

#[test]
fn a_job_with_work_that_does_not_end_is_left_open_and_taken_up_again() {
    let job = Job::new("(while [ -e run ]; do sleep 0.02; done) & echo $! > child;");
    let error = thread::scope(|scope| {
        let first = scope.spawn(|| job.supervise(Some(1), &Interrupts::never()));
        let _go = Go(&job);
        wait_until("the worker is followed", || job.state().1 == "RUNNING");
        job.end_worker();
        refused(first.join().unwrap())
    });
    assert_eq!(error.kind, ErrorKind::OwnedWorkDetachedError);
    let child = fs::read_to_string(job.root().join("child")).unwrap();
    let child: i32 = child.trim().parse().unwrap();
    assert!(stat(child).is_some() && job.is_free());
    assert_eq!(job.state(), (json!("LAUNCHED"), json!("DRAINING")));
    assert!(job.record()["drain_detached_at"].is_string());
    let root = job.root();
    let held = job::owned_work_hold(
        &job::read_job_record(&job.file()).unwrap(),
        root,
        &Processes::system(),
    );
    assert!(held.unwrap().is_some());

    let ended = job.supervise(None, &Interrupts::at_checks(&[3]));
    assert!(matches!(ended, Err(JobError::Interrupted)), "{ended:?}");
    assert!(stat(child).is_some() && job.is_free());

    fs::remove_file(root.join("run")).unwrap();
    job.supervise(None, &Interrupts::never()).unwrap();
    assert_eq!(job.state(), (json!("COMPLETED"), json!("ENDED")));
}

/// A run that holds the lifecycle lock of `target`.
fn holder(target: &Path) -> Proc {
    let script = "import fcntl, os, sys, time\n\
                  fd = os.open(sys.argv[1], os.O_RDONLY)\n\
                  fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)\n\
                  print('held', flush=True)\n\
                  time.sleep(60)";
    let mut child = Command::new("python3")
        .args(["-c", script])
        .arg(target.join(".git"))
        .stdout(Stdio::piped())
        .spawn()
        .map(Proc)
        .expect("python3, which holds the lock, starts");
    let mut line = String::new();
    let mut said = BufReader::new(child.stdout.take().unwrap());
    said.read_line(&mut line).unwrap();
    assert_eq!(line, "held\n");
    child
}

fn repository(dir: &Scratch) -> PathBuf {
    let repo = dir.path().canonicalize().unwrap().join("repo");
    let git = Command::new("git").args(["init", "-q"]).arg(&repo).status();
    assert!(git.unwrap().success());
    repo
}

/// Whether `/proc` has the process numbers of this namespace, be it the first one or not. `/proc/locks`
/// shows only the processes of the namespace of its `/proc`.
fn proc_shows_own_numbers() -> bool {
    let own = fs::read_link("/proc/self").unwrap();
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let mut lines = status.lines();
    let numbers = lines.find_map(|line| line.strip_prefix("NSpid:"));
    own.as_os_str() == std::process::id().to_string().as_str()
        && numbers.is_none_or(|line| line.split_whitespace().count() == 1)
}

#[test]
fn the_refusal_of_the_lifecycle_lock_names_the_run_that_waits() {
    let dir = Scratch::new();
    let repo = repository(&dir);
    let runtime = dir.path().join("runtime");
    let other = holder(&repo);
    // Beside the `/proc` of another namespace there is nothing by this number.
    let ticks = stat(other.pid()).map(|stat| stat.2);
    let run = json!({
        "run_id": "run-1", "state": "running", "target_repo": repo,
        "controller_process": {"pid": other.pid(), "start_ticks": ticks},
    });
    fs::create_dir_all(runtime.join("runs/run-1")).unwrap();
    fs::write(runtime.join("runs/run-1.json"), run.to_string()).unwrap();
    let event = json!({"event": "waiting", "gate": "checks", "deadline": "soon"});
    let log = runtime.join("runs/run-1/events.jsonl");
    fs::write(log, event.to_string()).unwrap();

    let take = || lock_lifecycle(&runtime, &repo, &Processes::system()).map(drop);
    let error = refused(take());
    assert_eq!(error.kind, ErrorKind::LifecycleWorkerActiveError);
    let shown = proc_shows_own_numbers();
    let named = error.message.contains("Run run-1 holds it");
    assert_eq!(named, shown, "{error}");
    drop(other);
    take().unwrap();
}

/// The worker of a job has ended, and a child of it runs in its group: with the mark of the job it is named
/// with the command that ends it, without one it is only named.
#[test]
fn the_refusal_of_the_lifecycle_lock_names_what_an_ended_worker_left() {
    assert!(
        proc_shows_own_numbers(),
        "/proc is that of another PID namespace; this test needs its own, as `unshare --pid --fork --mount-proc` gives"
    );
    let dir = Scratch::new();
    let repo = repository(&dir);
    let runtime = dir.path().join("runtime");
    let id = dir.path().file_name().unwrap().to_str().unwrap();
    let _other = holder(&repo);
    for is_marked in [true, false] {
        let mut leader = Command::new("/bin/sh");
        leader
            .args(["-c", "sleep 60 > /dev/null & echo $!"])
            .process_group(0);
        leader.env_remove(OWNERSHIP_VAR).stdout(Stdio::piped());
        if is_marked {
            leader.env(OWNERSHIP_VAR, id);
        }
        let leader = leader.spawn().unwrap();
        let process =
            capture_worker_process(Path::new("/proc"), std::process::id() as i32).to_dict();
        let mut process: Json = serde_json::from_str(&dumps(&process).unwrap()).unwrap();
        process["pid"] = json!(leader.id());
        let said = leader.wait_with_output().unwrap().stdout;
        let child = String::from_utf8(said).unwrap().trim().to_owned();
        let mark = is_marked.then_some(id);
        wait_until("the child runs", || {
            has_started(child.parse().unwrap(), "sleep", mark)
        });
        let record = json!({
            "schema_version": 1, "job_id": id, "ownership_tag": id, "status": "LAUNCHED",
            "target_repo": repo, "worker_process": process,
        });
        fs::create_dir_all(runtime.join("jobs")).unwrap();
        fs::write(runtime.join(format!("jobs/{id}.json")), record.to_string()).unwrap();
        let ended = lock_lifecycle(&runtime, &repo, &Processes::system()).map(drop);
        assert!(Command::new("kill").arg(&child).status().unwrap().success());
        let text = refused(ended).message;
        let told = match is_marked {
            true => format!("1 process(es) it owns are still running: pid {child} (sleep 60)"),
            false => format!("running process(es) {child} have the number of its process group"),
        };
        assert!(text.contains(&told), "{text}");
        assert_eq!(
            text.contains(&format!("(`kill {child}`)")),
            is_marked,
            "{text}"
        );
        assert!(!text.contains("kill -TERM"), "{text}");
    }
}
