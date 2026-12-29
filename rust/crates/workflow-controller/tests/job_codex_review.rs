//! A Ctrl-C at each point where the job of a review by Codex looks for one: the record on disk is then
//! enough to end the job, the job has finished only when the Workflow has the verdict, and the Workflow
//! gets the verdict once.

mod own_home;
mod scratch_repo;

use own_home::OwnHome;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, Once};

use scratch_repo::Folder;
use workflow_controller::codex_worker_job::LaunchOptions;
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::job::{
    read_job_record, reconcile_codex_review, run_codex_review, CodexReview, JobError, JobProcesses,
    Processes, Site, NON_TERMINAL_STATUSES, STATUS_FAILED, STATUS_FINISHED, STATUS_INTERRUPTED,
};
use workflow_controller::routing::ResolvedRoute;
use workflow_controller::value::Value;
use workflow_controller::worker::{WorkerResult, SUCCESS};
use workflow_core::clock::FixedClock;
use workflow_platform::process::Interrupts;

const VERDICT: &str = "Status: APPROVE

## Blocking findings

None.

## Important findings

None.

## Optional findings

None.

## Missing tests

None.

## Architecture and maintainability concerns

None.

## Migration and data-integrity concerns

None.

## Usability concerns

None.

## Required acceptance criteria

None.
";

/// Makes a repository with the Workflow and a plan to review, and the record of a `LAUNCHED` job.
const BUILD: &str = r#"
import os, subprocess, sys
from pathlib import Path
component = Path(sys.argv[1])
sys.path.insert(0, str(component / "adapters"))
import job_codex_review_wrappers as jobs
jobs.build_target(Path.cwd(), component / "fixtures/workflow-2.29.22-scripts.tar.gz", "plan")
subprocess.run(["sh", "fresh.sh"], check=True)
subprocess.run(["python3", "launched.py"], check=True)
"#;

fn field<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    let next = |value: &'a Value, key: &&str| value.get(key).unwrap_or(&Value::None);
    keys.iter().fold(value, next)
}

fn text<'a>(value: &'a Value, keys: &[&str]) -> &'a str {
    match field(value, keys) {
        Value::Str(text) => text,
        other => panic!("{keys:?} is {other:?}"),
    }
}

fn run(program: &mut Command) {
    let done = program.output().unwrap();
    let problem = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{program:?}: {problem}");
}

struct Scene {
    folder: Folder,
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        let component = Path::new(env!("CARGO_MANIFEST_DIR"));
        let component = component.join("../../parity/components/controller");
        let mut python = Command::new("python3");
        run(python
            .args(["-B", "-c", BUILD])
            .arg(component)
            .current_dir(folder.path())
            // Compiled files would go into the review bundle, with the time of their source.
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .own_home(folder.path()));
        fs::create_dir(folder.path().join("operator")).unwrap();
        fs::write(folder.path().join("operator/auth.json"), "{}").unwrap();
        Scene { folder }
    }

    fn keep(&self) {
        run(Command::new("sh")
            .args(["-c", "mkdir kept-scene && cp -a target rt asked kept-scene"])
            .current_dir(self.folder.path()));
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Puts everything back to what it was at [`Scene::keep`].
    fn restore(&self) {
        run(Command::new("sh")
            .args(["-c", "rm -rf target rt asked && cp -a kept-scene/. ."])
            .current_dir(self.folder.path()));
    }

    fn record(&self) -> Value {
        read_job_record(&self.path("rt/jobs/job1.json")).unwrap()
    }

    /// How often the Workflow was asked to take the verdict.
    fn asked(&self) -> usize {
        fs::read_to_string(self.path("asked"))
            .unwrap()
            .lines()
            .count()
    }

    fn has_verdict(&self) -> bool {
        let state = self.path("target/docs/ai-workflow/WORKFLOW_STATE.json");
        let state = fs::read_to_string(state).unwrap();
        !state.contains(r#""phase": "AWAITING_LOCAL_PLAN_REVIEW""#)
    }

    fn with<T>(&self, interrupts: &Interrupts, call: impl FnOnce(&Site) -> T) -> T {
        let clock = FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap();
        let (root, runtime_root) = (self.path("target"), self.path("rt"));
        call(&Site::new(&root, &runtime_root, &clock, interrupts))
    }

    fn review(&self, interrupts: &Interrupts) -> Result<Value, JobError> {
        let record = self.record();
        let route = ResolvedRoute {
            role: text(&record, &["worker_route", "role"]).to_owned(),
            model: Some("gpt-x".to_owned()),
            effort: None,
            single_agent: false,
            model_source: "role_default".to_owned(),
            effort_source: "role_default".to_owned(),
            harness: "codex".to_owned(),
            harness_source: "explicit".to_owned(),
        };
        let mut launch = |_: &str, _: &str, options: LaunchOptions| {
            let mut worker = Command::new("sleep")
                .arg("300")
                .process_group(0)
                .spawn()
                .unwrap();
            let pid = i32::try_from(worker.id()).unwrap();
            let spawned = (options.on_spawn)(pid, pid);
            worker.kill().unwrap();
            worker.wait().unwrap();
            spawned?;
            let layout = WorkerLayout::new(options.runtime_root, options.job_id);
            fs::write(layout.last_message(), VERDICT).unwrap();
            Ok(result())
        };
        self.with(interrupts, |site| {
            let review = CodexReview {
                site,
                route: &route,
                state_identity: Some(text(&record, &["protocol", "state_identity"])),
                operator_home: &self.path("operator"),
                timeout: None,
                brief: None,
            };
            run_codex_review(&review, None, record.clone(), None, &mut launch)
        })
        .map(|ended| ended.record)
    }

    fn resume(&self, interrupts: &Interrupts) -> Result<Value, JobError> {
        let processes = JobProcesses {
            scan: &|_| Ok((vec![], true)),
            guidance: &|_| Ok(String::new()),
            on: &Processes::system(),
        };
        let asked = self.asked();
        let ended = self.with(interrupts, |site| {
            reconcile_codex_review(site, &self.record(), &processes)
        });
        assert_eq!(self.asked(), asked, "a resume gives no verdict");
        ended
    }

    /// What tells the states of a job apart that a Ctrl-C can leave. The process has another number in
    /// each run, and a scene its own folder, tag and times in the archive of the bundle.
    fn left(&self) -> String {
        let look = "cat ../asked docs/ai-workflow/WORKFLOW_STATE.json
            git status --porcelain; git for-each-ref; find .ai-review -type f ! -name '*.gz' | sort | xargs sha256sum
            cd ../rt; ls -A reviews worker/job1 worker/job1/codex-home; sha256sum reviews/*";
        let mut shell = Command::new("sh");
        let shell = shell.args(["-c", look]).current_dir(self.path("target"));
        let mut record = self.record();
        if let Value::Dict(fields) = &mut record {
            let own = ["worker_process", "ownership_tag"];
            for (_, value) in fields.iter_mut().filter(|(key, _)| own.contains(&&**key)) {
                *value = Value::Bool(true);
            }
        }
        let files = shell.output().unwrap().stdout;
        let files = String::from_utf8_lossy(&files);
        let folder = self.folder.path().display().to_string();
        format!("{record:?}\n{files}").replace(&folder, ".")
    }

    /// The record tells what the Workflow has, and nothing of the reviewer is left.
    fn assert_ended(&self, point: u32) {
        let record = self.record();
        let status = text(&record, &["status"]);
        if self.has_verdict() {
            assert_eq!(status, STATUS_FINISHED, "{point}");
            assert_eq!(self.asked(), 1, "{point}");
        } else {
            let known = [STATUS_FAILED, STATUS_INTERRUPTED];
            assert!(known.contains(&status), "{point}: {status}");
            // A Ctrl-C can end the Workflow after the call and before it took anything.
            assert!(self.asked() <= 1, "{point}");
        }
        for left in ["tree", "codex-home/auth.json"] {
            assert!(
                !self.path("rt/worker/job1").join(left).exists(),
                "{point}: {left}"
            );
        }
    }
}

fn result() -> WorkerResult {
    WorkerResult {
        outcome: SUCCESS,
        returncode: Some(0),
        fields: vec![
            ("subtype", Value::Str("success".to_owned())),
            ("result", Value::Str(String::new())),
            ("duration_ms", Value::int(1)),
        ],
        stdout: String::new(),
        stderr: String::new(),
        raw_json: None,
        stream_diagnosis: None,
        owned_processes_seen: None,
    }
}

/// How many times a review looks for a Ctrl-C, and a resume.
const CHECKS: u32 = 128;
const CHECKS_OF_A_RESUME: u32 = 30;
/// Every so many checks one is tried whatever the state is.
const STEP: usize = 16;

/// The states that a Ctrl-C left and that a resume has ended since.
type Resumed = Mutex<HashSet<String>>;

/// Runs `attempt` with a Ctrl-C at one of the `checks` of a job, and once with one after them; it gives
/// the state on disk and whether it met the Ctrl-C, and resumes from a state that is not in [`Resumed`]
/// yet. The last check is always tried and the one after it must not be met, so `checks` is their exact
/// number.
///
/// Each step of a job adds to what is on disk, so two checks with the same state have nothing between
/// them. Between two others, the checks where the state changes are looked for by halves. Some threads
/// share the checks, each with a scene of its own that `prepare` changes first.
///
/// Gives how many states were resumed from.
fn at_each_change(
    threads: usize,
    checks: u32,
    prepare: impl Fn(&Scene) + Sync,
    attempt: impl Fn(&Scene, u32, &Interrupts, &Resumed) -> (String, bool) + Sync,
) -> usize {
    // The first query of a process also asks which Python there is, which is more checks.
    static WARM: Once = Once::new();
    WARM.call_once(|| {
        Scene::new().review(&Interrupts::never()).unwrap();
    });
    let resumed = Resumed::default();
    let found = Mutex::new(BTreeMap::new());
    let scenes: Vec<Mutex<Option<Scene>>> = (0..threads).map(|_| Mutex::default()).collect();
    let mut points: Vec<u32> = (1..checks).step_by(STEP).collect();
    points.extend([checks, checks + 1]);
    while !points.is_empty() {
        let left = Mutex::new(points);
        std::thread::scope(|scope| {
            for scene in &scenes {
                scope.spawn(|| {
                    let mut scene = scene.lock().unwrap();
                    let scene = scene.get_or_insert_with(|| {
                        let scene = Scene::new();
                        prepare(&scene);
                        scene.keep();
                        scene
                    });
                    let next = || left.lock().unwrap().pop();
                    while let Some(point) = next() {
                        scene.restore();
                        let interrupts = Interrupts::at_checks(&[point]);
                        let (state, is_met) = attempt(scene, point, &interrupts, &resumed);
                        assert_eq!(is_met, point <= checks, "{point} of {checks} checks");
                        found.lock().unwrap().insert(point, state);
                    }
                });
            }
        });
        let found = found.lock().unwrap();
        let pairs = found.iter().zip(found.iter().skip(1));
        let open = pairs.filter(|((low, was), (high, is))| was != is && *high - *low > 1);
        points = open.map(|((low, _), (high, _))| (low + high) / 2).collect();
    }
    let resumed = resumed.into_inner().unwrap();
    resumed.len()
}

#[test]
fn a_ctrl_c_in_a_review_is_recovered() {
    let after_verdict = AtomicU32::new(0);
    let attempt = |scene: &Scene, point: u32, interrupts: &Interrupts, resumed: &Resumed| {
        let ended = scene.review(interrupts);
        let is_met = matches!(ended, Err(JobError::Interrupted));
        let state = scene.left();
        assert!(is_met || ended.is_ok(), "{point}: {ended:?}");
        let record = scene.record();
        let is_open = NON_TERMINAL_STATUSES.contains(&text(&record, &["status"]));
        assert_eq!(is_open, is_met, "{point}");
        if is_met {
            let has_stage = record.get("codex_review").is_some();
            if scene.has_verdict() {
                // The record never hides that the Workflow may have it.
                let stage = text(&record, &["codex_review", "stage"]);
                let told = ["recording", "recorded"].contains(&stage);
                assert!(told, "{point}: {stage}");
                after_verdict.fetch_add(1, Ordering::SeqCst);
            }
            // Before the first stage a resume treats the job as any other.
            if !has_stage || !resumed.lock().unwrap().insert(state.clone()) {
                return (state, true);
            }
            scene.resume(&Interrupts::never()).unwrap();
        }
        scene.assert_ended(point);
        (state, is_met)
    };
    let states = at_each_change(4, CHECKS, |_| (), attempt);
    // The stage `preparing`, the process, `recording`, `COMPLETED`. When the Ctrl-C ends the Workflow
    // depends on the machine: before its first line, before its write, or after it.
    assert!((4..=6).contains(&states), "{states}");
    assert!(after_verdict.into_inner() > 0);
}

#[test]
fn a_ctrl_c_in_a_resume_leaves_the_record() {
    // As after a stop between the Workflow's answer and its place in the record.
    let prepare = |scene: &Scene| {
        scene.review(&Interrupts::never()).unwrap();
        let file = scene.path("rt/jobs/job1.json");
        let kept = fs::read_to_string(&file).unwrap();
        let open = kept
            .replace(r#""stage": "recorded""#, r#""stage": "recording""#)
            .replace(r#""status": "FINISHED""#, r#""status": "LAUNCHED""#);
        fs::write(&file, open).unwrap();
    };
    let attempt = |scene: &Scene, point: u32, interrupts: &Interrupts, resumed: &Resumed| {
        let before = scene.record();
        let ended = scene.resume(interrupts);
        let is_met = matches!(ended, Err(JobError::Interrupted));
        let state = scene.left();
        assert!(is_met || ended.is_ok(), "{point}: {ended:?}");
        if is_met {
            assert_eq!(scene.record(), before, "{point}");
            if !resumed.lock().unwrap().insert(state.clone()) {
                return (state, true);
            }
            scene.resume(&Interrupts::never()).unwrap();
        }
        scene.assert_ended(point);
        (state, is_met)
    };
    let states = at_each_change(1, CHECKS_OF_A_RESUME, prepare, attempt);
    assert_eq!(states, 1);
}
