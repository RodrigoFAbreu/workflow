//! A Ctrl-C at each point where `resume` and `resume --abandon` look for one: the files are then such
//! that the same call, made again, ends every job as it would have ended without the Ctrl-C.

mod own_home;
mod processes;
mod scratch_repo;

use own_home::OwnHome;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use processes::{is_zombie, start, stat, Proc};
use scratch_repo::Folder;
use serde_json::{json, Value as Json};
use workflow_controller::errors::ErrorKind;
use workflow_controller::job::{self, JobError, Processes, Resuming, Supervising};
use workflow_controller::lock::acquire_lifecycle_lock;
use workflow_controller::value::{dumps, Value};
use workflow_controller::worker::{capture_worker_process, read_process_context, OWNERSHIP_VAR};
use workflow_core::clock::{Clock, FixedClock};
use workflow_platform::process::Interrupts;

/// Makes the files of a run of the parity cases in the folder `scene`.
const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import job_resume_wrappers as jobs
os.umask(0o022)
jobs.Scene(Path.cwd() / "scene", {}, json.loads(sys.argv[2]), None)
"#;

/// A job `g` of a Codex worker whose commit was merged when its Controller was lost, and refreshed
/// credentials of the review `e` and of the functional test `f`.
const LANDED: &str = r#"set -e
mkdir -p rt/worker/g/codex-home rt/reviews/e/codex-home rt/functional/f/claude-home
echo from-g > rt/worker/g/codex-home/auth.json
echo from-e > rt/reviews/e/codex-home/auth.json
echo 'Status: APPROVE' > rt/reviews/e/verdict.md
echo from-f > rt/functional/f/claude-home/.credentials.json
git clone -q repo rt/worker/g/tree
cd rt/worker/g/tree
git config user.name x; git config user.email x@example.invalid
git config maintenance.auto false; git config gc.auto 0
echo two >> src.txt; git commit -q -am work
tip=$(git rev-parse HEAD)
cd "$OLDPWD"
sed -i "s/THE-TIP/$tip/" rt/jobs/g.json
git -C repo fetch -q ../rt/worker/g/tree main:refs/controller/landing/g
git -C repo merge -q --ff-only refs/controller/landing/g
"#;

/// What is on disk: the files of the runtime, the operator's credentials and the target.
const LOOK: &str = r"
cd rt; find . -type f ! -name '*.lock' ! -name decision.json ! -path '*/tree/*' ! -name events.jsonl |
  LC_ALL=C sort | while read -r file; do echo; echo ${file}: $(cat $file); done
cat ../operator/auth.json ../operator/.credentials.json
cd ../repo; git status --porcelain; git for-each-ref; git ls-files -s; ls ../rt/worker ../rt/worker/*";

/// One test at a time, and in a test one thread: a child that another thread starts holds a copy of
/// every descriptor until its `exec`, and so could keep a lifecycle lock that was just released. The
/// Controller itself starts programs from one thread only.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Scene {
    folder: Folder,
}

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
        let scene = Scene { folder };
        scene.shell("cp -a . ../kept");
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join("scene").join(name)
    }

    fn shell(&self, script: &str) -> String {
        let done = Command::new("sh")
            .args(["-c", script])
            .current_dir(self.path(""))
            .output()
            .unwrap();
        String::from_utf8(done.stdout).unwrap()
    }

    /// Puts everything back to what it was at the start.
    fn restore(&self) {
        self.shell("find . -mindepth 1 -delete; cp -a ../kept/. .");
    }

    fn with<T>(&self, interrupts: &Interrupts, call: impl FnOnce(&Resuming) -> T) -> T {
        self.among(&Processes::system(), interrupts, call)
    }

    fn among<T>(
        &self,
        processes: &Processes,
        interrupts: &Interrupts,
        call: impl FnOnce(&Resuming) -> T,
    ) -> T {
        let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
        self.timed(&clock, processes, interrupts, call)
    }

    fn timed<T>(
        &self,
        clock: &dyn Clock,
        processes: &Processes,
        interrupts: &Interrupts,
        call: impl FnOnce(&Resuming) -> T,
    ) -> T {
        call(&Resuming {
            on: Supervising {
                runtime_root: &self.path("rt"),
                root: &self.path("repo"),
                generation: Some(&Value::int(5)),
                processes,
                drain_detach_seconds: None,
                clock,
                now: || 1_767_323_045.0,
                interrupts,
            },
            drift: None,
        })
    }

    fn shown(&self) -> String {
        let folder = self.folder.path().display().to_string();
        without_random(&self.shell(LOOK)).replace(&folder, ".")
    }

    fn events(&self) -> HashSet<String> {
        let events = without_random(&self.shell("cat rt/jobs/*/events.jsonl"));
        events.lines().map(str::to_owned).collect()
    }

    /// The lock that every command for the target takes.
    fn assert_lock_is_free(&self) {
        assert!(acquire_lifecycle_lock(&self.path("repo")).is_ok());
    }
}

/// The text without the random digits at the end of the name of a second copy and of a scene's tag.
fn without_random(text: &str) -> String {
    let without = |text: &str, start: &str, digits: usize| {
        let mut parts = text.split(start);
        let first = parts.next().unwrap().to_owned();
        parts.fold(first, |shown, part| shown + start + &part[digits..])
    };
    let text = without(text, "20260102T030405Z-", 8);
    without(&text, "\"ownership_tag\": \"tag-", 16)
}

/// How the credentials went back is told by the call that brought them; a later one finds nothing.
fn without_credentials(left: &str) -> String {
    let is_told = |line: &&str| !line.contains("\"credentials\"");
    let words = left.replace(", \"", ",\n\"").replace(" \"", "\n\"");
    words.lines().filter(is_told).collect::<Vec<_>>().join("\n")
}

/// Makes `call` with a Ctrl-C at each of its checks where the files on disk change, and then, once for
/// each state that this leaves, again without one. Gives the number of these states.
///
/// A call only adds to what is on disk, so two checks with the same state have nothing between them;
/// the checks where it changes are found by halves.
fn at_each_change(
    run: &Json,
    call: impl Fn(&Resuming, bool) -> Result<(), JobError> + Sync,
) -> usize {
    // More than one would disturb each other: see `alone`.
    const THREADS: usize = 1;
    let scenes: Vec<Scene> = std::thread::scope(|scope| {
        let made = (0..THREADS).map(|_| scope.spawn(|| Scene::new(run)));
        let made: Vec<_> = made.collect();
        made.into_iter().map(|made| made.join().unwrap()).collect()
    });
    let whole = |scene: &Scene| {
        scene
            .with(&Interrupts::never(), |on| call(on, false))
            .unwrap();
        (without_credentials(&scene.shown()), scene.events())
    };
    let expected = whole(&scenes[0]);
    let resumed = Mutex::new(HashSet::new());
    let found = Mutex::new(BTreeMap::new());
    let attempt = |scene: &Scene, point: u32| {
        scene.restore();
        let ended = scene.with(&Interrupts::at_checks(&[point]), |on| call(on, false));
        scene.assert_lock_is_free();
        let is_met = matches!(ended, Err(JobError::Interrupted));
        assert!(is_met || ended.is_ok(), "{point}: {ended:?}");
        let state = scene.shown() + &format!("{:?}", scene.events().len());
        found.lock().unwrap().insert(point, (state.clone(), is_met));
        if is_met && resumed.lock().unwrap().insert(state) {
            scene
                .with(&Interrupts::never(), |on| call(on, true))
                .unwrap();
            assert_eq!(without_credentials(&scene.shown()), expected.0, "{point}");
            // An event whose record was written is not told again.
            assert!(scene.events().is_subset(&expected.1), "{point}");
        }
    };
    // One after the last check, at which the call is not stopped.
    let mut last = 64;
    loop {
        attempt(&scenes[0], last);
        if !found.lock().unwrap()[&last].1 {
            break;
        }
        last *= 2;
    }
    let mut points = vec![1];
    while !points.is_empty() {
        let left = Mutex::new(points);
        std::thread::scope(|scope| {
            for scene in &scenes {
                let next = || left.lock().unwrap().pop();
                scope.spawn(move || {
                    while let Some(point) = next() {
                        attempt(scene, point);
                    }
                });
            }
        });
        let found = found.lock().unwrap();
        let pairs = found.iter().zip(found.iter().skip(1));
        let open = pairs.filter(|((low, was), (high, is))| was != is && *high - *low > 1);
        points = open.map(|((low, _), (high, _))| (low + high) / 2).collect();
    }
    let states = resumed.into_inner().unwrap().len();
    println!("{states} states, {last} checks at most");
    states
}

fn landing(name: &str) -> Json {
    json!({"base": "worker_done", "set": {
        "codex_worker.clone": {"path": format!("$root/rt/worker/{name}/tree"), "branch": "main", "base": "$head"},
        "codex_worker.landing": {"outcome": "started", "base": "$head", "tip": "THE-TIP", "branch": "main"},
    }})
}

#[test]
fn a_ctrl_c_in_a_resume_is_made_good_by_the_next_one() {
    let _alone = alone();
    let run = json!({"records": {
        "a": {"base": "planned"}, "b": {"base": "launched"}, "d": {"base": "old_launched"},
        "e": {"base": "review"}, "f": {"base": "functional"}, "g": landing("g"),
    }, "sh": LANDED});
    let states = at_each_change(&run, |resuming, _| {
        let ended = resuming.resume()?;
        assert_eq!(ended.len(), 6);
        Ok(())
    });
    assert!(states >= 7, "{states}");
}

#[test]
fn a_ctrl_c_in_an_abandon_is_made_good_by_the_next_one() {
    let _alone = alone();
    let run = json!({"records": {
        "b": {"base": "launched"}, "e": {"base": "review"}, "f": {"base": "functional"}, "g": landing("g"),
    }, "files": {"rt/jobs/c.json": "no record", "rt/jobs/abandoned/c.json": "older"}, "sh": LANDED});
    let states = at_each_change(&run, |resuming, is_again| {
        for id in ["b", "c", "e", "f", "g"] {
            match resuming.abandon(OsStr::new(id), false) {
                Err(JobError::Refused(error)) if is_again => {
                    // A file that was replaced names no target any more.
                    let known = ["already terminal", "belongs to target None"];
                    let is_ended = known.iter().any(|text| error.message.contains(text));
                    assert!(is_ended, "{error}");
                }
                ended => {
                    ended?;
                }
            }
        }
        Ok(())
    });
    assert!(states >= 6, "{states}");
}

/// The record is refused by its own name, and no file changes, whatever the record says.
#[test]
fn an_open_record_whose_job_id_names_no_job_file_is_refused() {
    let _alone = alone();
    for base in ["planned", "review", "functional"] {
        for id in [json!(""), json!(7), json!({"absent": true})] {
            let scene = Scene::new(&json!({
                "records": {"a": {"base": base, "set": {"job_id": id}}},
            }));
            let interrupts = Interrupts::never();
            let before = scene.shown();
            let Err(JobError::Refused(error)) = scene.with(&interrupts, |on| on.resume()) else {
                panic!("{base}, {id}: not refused");
            };
            assert!(
                error
                    .message
                    .contains("jobs/a.json: its `job_id` names no job file"),
                "{error}"
            );
            assert_eq!(scene.shown(), before, "{base}, {id}");

            let ended = scene.with(&interrupts, |resuming| {
                resuming.abandon(OsStr::new("a"), false)
            });
            if base == "planned" {
                assert!(ended.is_ok(), "{id}");
                assert!(scene.shell("cat rt/jobs/a.json").contains("FAILED"), "{id}");
            } else {
                assert!(matches!(ended, Err(JobError::Refused(_))), "{base}, {id}");
                assert_eq!(scene.shown(), before, "{base}, {id}");
            }
            scene.assert_lock_is_free();
        }
    }
}

/// The worker is not the Controller's to end, and the next Controller must be able to take the job up.
#[test]
fn a_ctrl_c_leaves_a_worker_alone_and_every_lock_free() {
    let _alone = alone();
    let run = json!({"records": {"a": {"base": "launched"}, "b": {"base": "launched"}}});
    let scene = Scene::new(&run);
    let worker = start(&["sleep", "60"], 0);
    let process = capture_worker_process(Path::new("/proc"), worker.pid()).to_dict();
    let file = scene.path("rt/jobs/a.json");
    let mut record: Json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["worker_process"] = serde_json::from_str(&dumps(&process).unwrap()).unwrap();
    record["worker_state"] = json!({"state": "RUNNING", "since": "2026-01-02T03:00:00Z"});
    let out = |name: &str| {
        fs::write(scene.path(name), "").unwrap();
        scene.path(name)
    };
    record["worker_streams"] = json!({"stdout_path": out("stdout"), "stderr_path": out("stderr")});
    fs::write(&file, record.to_string()).unwrap();
    let runs = || stat(worker.pid()).is_some() && !is_zombie(worker.pid());
    let status = |id: &str| {
        let path = scene.path(&format!("rt/jobs/{id}.json"));
        job::read_job_record(&path).unwrap().get("status").cloned()
    };
    let launched = Some(Value::Str(job::STATUS_LAUNCHED.to_owned()));
    for point in 1..=12 {
        let ended = scene.with(&Interrupts::at_checks(&[point]), |on| on.resume());
        assert!(
            matches!(ended, Err(JobError::Interrupted)),
            "{point}: {ended:?}"
        );
        assert!(runs(), "{point}");
        scene.assert_lock_is_free();
        let never = Interrupts::never();
        assert!(job::supervisor_lock(&scene.path("rt"), "a", &Value::None, "", &never).is_ok());
        assert_eq!(
            [status("a"), status("b")],
            [launched.clone(), launched.clone()]
        );
    }
    for acknowledge in [false, true] {
        let ended = scene.with(&Interrupts::never(), |on| {
            on.abandon(OsStr::new("a"), acknowledge)
        });
        assert!(matches!(ended, Err(JobError::Refused(_))), "{ended:?}");
        assert!(runs() && status("a") == launched);
    }
}

/// The processes of a job of Codex that a lost Controller left: its worker, and a child of it in a
/// session of its own. Both have the tag of the job.
struct Orphans {
    scene: Scene,
    worker: Proc,
    child: Proc,
    /// The processes of this host in a folder that nobody can list, though each one can be looked up.
    unlistable: PathBuf,
}

impl Orphans {
    fn new() -> Self {
        Orphans::of("worker")
    }

    /// `base` says what the job is: a worker of Codex, or its review.
    fn of(base: &str) -> Self {
        let run = json!({"records": {"a": {"base": base, "set": {
            "ownership_tag": "$tag-a", "worker_state": {"state": "RUNNING", "since": "2026-01-02T03:00:05Z"},
        }}}, "sh": "mkdir -p rt/worker/a/codex-home rt/worker/a/tree
            echo '{\"tokens\": \"new\"}' > rt/worker/a/codex-home/auth.json",
        "flow": {"reconcile": [{"result": {
            "class": "no_progress", "to": {"phase": "PLANNING", "state_identity": "sha256:aa"},
        }}]}});
        let scene = Scene::new(&run);
        let file = scene.path("rt/jobs/a.json");
        let mut record: Json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let tagged = |command: &mut Command| {
            let command = command.env(OWNERSHIP_VAR, record["ownership_tag"].as_str().unwrap());
            Proc(command.spawn().unwrap())
        };
        let worker = tagged(Command::new("sleep").arg("60").process_group(0));
        let child = tagged(Command::new("setsid").args(["sleep", "60"]));
        processes::wait_until("the session of the child", || {
            stat(child.pid()).is_some_and(|(_, group, _)| group == child.pid())
        });
        let process = capture_worker_process(Path::new("/proc"), worker.pid()).to_dict();
        record["worker_process"] = serde_json::from_str(&dumps(&process).unwrap()).unwrap();
        fs::write(&file, record.to_string()).unwrap();
        let unlistable = scene.path("../unlistable");
        fs::create_dir(&unlistable).unwrap();
        for pid in [worker.pid(), child.pid()] {
            let link = unlistable.join(pid.to_string());
            std::os::unix::fs::symlink(format!("/proc/{pid}"), link).unwrap();
        }
        fs::set_permissions(&unlistable, fs::Permissions::from_mode(0o111)).unwrap();
        assert!(fs::read_dir(&unlistable).is_err(), "this user can list it");
        Orphans {
            scene,
            worker,
            child,
            unlistable,
        }
    }

    /// What a resume must not change: the record, the copy of the credentials, and those of the operator.
    fn files(&self) -> String {
        let files = "cat rt/jobs/a.json rt/worker/a/codex-home/auth.json operator/auth.json";
        self.scene.shell(files)
    }

    /// A resume that cannot list the processes is refused, and changes no file.
    fn assert_refused(&self) {
        let before = self.files();
        let processes = Processes::new(&self.unlistable, read_process_context());
        let ended = self
            .scene
            .among(&processes, &Interrupts::never(), |on| on.resume());
        let Err(JobError::Refused(error)) = ended else {
            panic!("{ended:?}");
        };
        assert!(
            matches!(error.kind, ErrorKind::LifecycleWorkerUnverifiableError),
            "{error}"
        );
        assert!(error.message.contains("none is assumed gone"), "{error}");
        assert_eq!(self.files(), before);
        assert!(before.contains("LAUNCHED") && before.contains("\"new\""));
        self.scene.assert_lock_is_free();
    }

    /// A resume that can list them ends the job, and brings the credentials back.
    fn assert_reconciled(&self) {
        let ended = self
            .scene
            .with(&Interrupts::never(), |on| on.resume())
            .unwrap();
        assert_eq!(ended.len(), 1);
        let status = ended[0].get("status").cloned();
        assert_eq!(status, Some(Value::Str(job::STATUS_INTERRUPTED.to_owned())));
        assert!(!runs(&self.worker) && !runs(&self.child));
        assert!(!self.scene.path("rt/worker/a/codex-home/auth.json").exists());
        let operator = fs::read_to_string(self.scene.path("operator/auth.json")).unwrap();
        assert!(operator.contains("\"new\""), "{operator}");
    }
}

impl Drop for Orphans {
    /// The folder of the scene is removed after this, and for that it must be possible to list it.
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.unlistable, fs::Permissions::from_mode(0o755));
    }
}

fn runs(process: &Proc) -> bool {
    stat(process.pid()).is_some() && !is_zombie(process.pid())
}

/// `VerdictRowsTest` of the Python Controller: a list of processes that cannot be read says nothing.
#[test]
fn a_resume_that_cannot_list_the_processes_ends_the_worker_and_reconciles_nothing() {
    let _alone = alone();
    let orphans = Orphans::new();
    orphans.assert_refused();
    assert!(!runs(&orphans.worker), "its group was not ended");
    assert!(runs(&orphans.child), "nobody could find it");
    orphans.assert_reconciled();
}

#[test]
fn a_resume_that_cannot_list_the_processes_of_an_ended_worker_reconciles_nothing() {
    let _alone = alone();
    let mut orphans = Orphans::new();
    for process in [&mut orphans.worker, &mut orphans.child] {
        process.kill().unwrap();
        process.wait().unwrap();
    }
    orphans.assert_refused();
    orphans.assert_reconciled();
}

/// After a restart of the host the number of the worker can belong to anybody's process.
#[test]
fn a_resume_that_cannot_list_the_processes_leaves_a_stranger_with_the_number_of_the_worker_alone() {
    let _alone = alone();
    let mut orphans = Orphans::new();
    for process in [&mut orphans.worker, &mut orphans.child] {
        process.kill().unwrap();
        process.wait().unwrap();
    }
    let stranger = processes::sleeper();
    let process = capture_worker_process(Path::new("/proc"), stranger.pid()).to_dict();
    let file = orphans.scene.path("rt/jobs/a.json");
    let mut record: Json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["worker_process"] = serde_json::from_str(&dumps(&process).unwrap()).unwrap();
    record["worker_process"]["boot_id"] = json!("00000000-0000-4000-8000-000000000000");
    fs::write(&file, record.to_string()).unwrap();
    orphans.assert_refused();
    assert!(runs(&stranger), "the refused resume ended a stranger");
    orphans.assert_reconciled();
    assert!(runs(&stranger), "the resume ended a stranger");
}

/// A job whose record names no worker can have left processes, which only its tag shows. When the
/// processes cannot be listed, the operator has to say that nothing of the job runs.
#[test]
fn an_abandon_that_cannot_list_the_processes_needs_the_word_of_the_operator() {
    let _alone = alone();
    let mut orphans = Orphans::new();
    for process in [&mut orphans.worker, &mut orphans.child] {
        process.kill().unwrap();
        process.wait().unwrap();
    }
    let file = orphans.scene.path("rt/jobs/a.json");
    let mut record: Json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["worker_process"] = Json::Null;
    fs::write(&file, record.to_string()).unwrap();
    let before = orphans.files();
    let processes = Processes::new(&orphans.unlistable, read_process_context());
    let abandon = |acknowledge| {
        let never = Interrupts::never();
        orphans.scene.among(&processes, &never, |on| {
            on.abandon(OsStr::new("a"), acknowledge)
        })
    };
    let Err(JobError::Refused(error)) = abandon(false) else {
        panic!("not refused");
    };
    assert_eq!(error.kind, ErrorKind::LifecycleWorkerUnverifiableError);
    let named = "a's owned processes cannot be verified from here";
    assert!(error.message.contains(named), "{error}");
    assert_eq!(orphans.files(), before);
    orphans.scene.assert_lock_is_free();

    let ended = abandon(true).unwrap();
    let status = ended.get("status").cloned();
    assert_eq!(status, Some(Value::Str(job::STATUS_FAILED.to_owned())));
}

/// Tells the time, and notes at each question whether the lifecycle lock of the target is taken.
struct Watch<'a> {
    target: &'a Path,
    taken: RefCell<Vec<bool>>,
}

impl Clock for Watch<'_> {
    fn now_unix_seconds(&self) -> i64 {
        let taken = acquire_lifecycle_lock(self.target).is_err();
        self.taken.borrow_mut().push(taken);
        1_767_323_045
    }
}

#[test]
fn an_abandon_holds_the_lock_of_the_target_until_the_record_is_written() {
    let _alone = alone();
    let records = json!({"records": {"a": {"base": "launched"}, "e": {"base": "review"}}});
    let scene = Scene::new(&records);
    let (target, never) = (scene.path("repo"), Interrupts::never());
    let watch = Watch {
        target: &target,
        taken: RefCell::default(),
    };
    for id in ["a", "e"] {
        let ended = scene.timed(&watch, &Processes::system(), &never, |on| {
            on.abandon(OsStr::new(id), false)
        });
        assert!(ended.is_ok(), "{ended:?}");
        let taken = watch.taken.take();
        assert!(!taken.is_empty() && taken.iter().all(|it| *it), "{taken:?}");
        scene.assert_lock_is_free();
    }
}

/// Until the anchor that a lost Controller left has ended, no other Controller takes the job up. The
/// folder in the place of `/proc` goes on to show it, so the wait for its end takes its whole time.
#[test]
fn an_abandon_holds_the_lock_of_the_job_while_it_ends_the_anchor() {
    let _alone = alone();
    let scene = Scene::new(&json!({"records": {"a": {"base": "launched"}}}));
    let anchor = processes::sleeper();
    let shown = scene.path("../shown").join(anchor.pid().to_string());
    fs::create_dir_all(&shown).unwrap();
    fs::copy(format!("/proc/{}/stat", anchor.pid()), shown.join("stat")).unwrap();
    // The folder is to count as one of this namespace.
    let own = std::process::id().to_string();
    std::os::unix::fs::symlink(own, shown.with_file_name("self")).unwrap();
    let process = capture_worker_process(Path::new("/proc"), anchor.pid()).to_dict();
    let file = scene.path("rt/jobs/a.json");
    let mut record: Json = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    record["worker_anchor"] = serde_json::from_str(&dumps(&process).unwrap()).unwrap();
    record["worker_state"] = json!({"state": "RUNNING", "since": "2026-01-02T03:00:00Z"});
    fs::write(&file, record.to_string()).unwrap();

    let lock = scene.path("rt/jobs/a/supervisor.lock");
    let is_ended = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let looks = scope.spawn(|| {
            processes::wait_until("the anchor is ended", || !runs(&anchor));
            let is_free = fs::File::open(&lock).unwrap().try_lock().is_ok();
            (is_free, is_ended.load(Ordering::SeqCst))
        });
        let processes = Processes::new(shown.parent().unwrap(), read_process_context());
        let ended = scene.among(&processes, &Interrupts::never(), |on| {
            on.abandon(OsStr::new("a"), false)
        });
        is_ended.store(true, Ordering::SeqCst);
        let Err(JobError::Refused(error)) = ended else {
            panic!("{ended:?}");
        };
        assert!(error.message.contains("nothing was abandoned"), "{error}");
        let (is_free, was_ended) = looks.join().unwrap();
        assert!(!was_ended, "the look came too late");
        assert!(!is_free, "another Controller could take the job up");
    });
}

/// The review of Codex loses its clone and its copy of the credentials when it is made up for, but not
/// before its processes are ended: they work in the one and can refresh the other.
#[test]
fn a_resume_that_cannot_list_the_processes_leaves_a_review_of_codex_its_files() {
    let _alone = alone();
    let orphans = Orphans::of("codex_review");
    let clone = orphans.scene.path("rt/worker/a/tree");
    orphans.assert_refused();
    assert!(clone.exists(), "the clone went before the processes");
    let never = Interrupts::never();
    let ended = orphans.scene.with(&never, |on| on.resume()).unwrap();
    assert_eq!(ended.len(), 1);
    assert!(!runs(&orphans.worker) && !runs(&orphans.child));
    assert!(!clone.exists());
    let operator = fs::read_to_string(orphans.scene.path("operator/auth.json")).unwrap();
    assert!(operator.contains("\"new\""), "{operator}");
}
