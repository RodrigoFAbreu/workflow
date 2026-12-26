//! The run of a Codex worker: what stays after a Ctrl-C at any check and a panic, whose processes a
//! deadline ends, and what a launch takes. The outcomes, the breaches and the refusals are in the
//! parity cases.
//!
//! The kill after a run looks through `/proc` for a tag, so each test runs in a PID namespace of
//! its own (`tests/namespace`). No test starts a real Codex.

#![deny(unsafe_code)]

#[macro_use]
mod namespace;
mod codex_scene;
mod program;

use std::cell::Cell;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use workflow_controller::anchor::OWNERSHIP_VAR;
use workflow_controller::codex_sandbox::StandIns;
use workflow_controller::codex_worker::{launch_codex_worker, CodexWorkerPlan};
use workflow_controller::codex_worker_job::LaunchOptions;
use workflow_controller::functional_review::Interpreter;
use workflow_controller::gitrepo::Environment;
use workflow_controller::harness;
use workflow_controller::review::{OnSpawn, Result, ReviewError, DEFAULT_EFFORT, DEFAULT_MODEL};
use workflow_controller::routing::ResolvedRoute;
use workflow_controller::worker::WorkerResult;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use codex_scene::{make_codex, NEW, OLD};
use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    a_ctrl_c_at_any_check_leaves_no_credentials,
    a_panic_returns_the_credentials,
    a_deadline_ends_the_processes_of_this_job_only,
    a_launch_takes_the_options_of_a_job,
    codex_has_no_worker_role,
];

const JOB: &str = "job";
const SAYS_OK: &str = "echo ok > \"$CODEX_HOME/../last-message.md\"\n";

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

fn route() -> ResolvedRoute {
    ResolvedRoute {
        role: "implementer".to_owned(),
        model: Some(DEFAULT_MODEL.to_owned()),
        effort: Some(DEFAULT_EFFORT.to_owned()),
        single_agent: false,
        model_source: String::new(),
        effort_source: String::new(),
        harness: "codex".to_owned(),
        harness_source: String::new(),
    }
}

/// The clone of a job, a verified build, the operator's home and a runtime root.
struct Scene {
    dir: Dir,
}

impl Scene {
    fn new(turn: &str) -> Self {
        let scene = Self { dir: Dir::new() };
        make_codex(&scene.dir.0, &scene.job(), "worker", turn);
        scene.make_clone();
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    fn job(&self) -> PathBuf {
        self.path("rt/worker").join(JOB)
    }

    /// The job as it is before its launch.
    fn make_clone(&self) {
        let script = r#"
            set -e
            export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
            rm -rf "$0"; mkdir -p "$0/tree"; cd "$0/tree"; git init -q -b main
            echo one > file; git add -A
            git -c user.name=t -c user.email=t@invalid commit -q -m one"#;
        assert!(sh(script).arg(self.job()).status().unwrap().success());
    }

    fn launch(
        &self,
        on_spawn: OnSpawn,
        interrupts: &Interrupts,
        limit: f64,
    ) -> Result<WorkerResult> {
        let binary = self.path("p/bin/codex").display().to_string();
        let program = self.path("program/workflow-controller");
        let plan = CodexWorkerPlan {
            task: "/review it",
            prompt: Some("Review it."),
            binary: &binary,
            stand_ins: StandIns {
                interpreter: Interpreter {
                    python: program.as_os_str(),
                    package_parent: Path::new("/unused"),
                },
                prefixes: &[],
            },
            inherited_env: &Environment::new(),
            real_home: Some(&self.path("home")),
            system_dirs: &["/usr"],
            system_dir: &self.path("etc"),
            interrupts,
        };
        let options = LaunchOptions {
            runtime_root: &self.path("rt"),
            job_id: JOB,
            operator_home: &self.path("operator"),
            cwd: &self.job().join("tree"),
            timeout: Some(limit),
            on_spawn,
            route: &route(),
            workflow_metadata: false,
        };
        launch_codex_worker(&plan, options)
    }

    fn assert_no_credentials(&self, case: &str) {
        assert!(!self.job().join("codex-home/auth.json").exists(), "{case}");
    }
}

fn a_ctrl_c_at_any_check_leaves_no_credentials() {
    let scene = Scene::new(SAYS_OK);
    let (mut before, mut after) = (0, 0);
    // Each wait looks more than once, so a step leaves some checks out.
    for number in (1..).step_by(3) {
        scene.make_clone();
        let ran = Cell::new(false);
        let mut spawned = |_: i32, _: i32| {
            ran.set(true);
            Ok(())
        };
        let ended = scene.launch(&mut spawned, &Interrupts::at_checks(&[number]), 20.0);
        scene.assert_no_credentials(&number.to_string());
        match ended {
            Err(ReviewError::Interrupted) => {
                *(if ran.get() { &mut after } else { &mut before }) += 1;
            }
            Ok(result) => {
                assert_eq!(result.outcome, "SUCCESS", "{result:?}");
                break;
            }
            Err(error) => panic!("{number}: {error:?}"),
        }
    }
    assert!(before > 0 && after > 0, "{before}, {after}");
}

fn a_panic_returns_the_credentials() {
    let scene = Scene::new("sleep 60\n");
    let mut spawned = |_: i32, _: i32| {
        fs::write(scene.job().join("codex-home/auth.json"), NEW).unwrap();
        panic!("on purpose")
    };
    let never = Interrupts::never();
    let ended = catch_unwind(AssertUnwindSafe(|| {
        scene.launch(&mut spawned, &never, 20.0)
    }));
    assert!(ended.is_err());
    let kept = fs::read_to_string(scene.path("operator/auth.json")).unwrap();
    assert_eq!(kept, NEW);
    scene.assert_no_credentials("panic");
}

fn a_deadline_ends_the_processes_of_this_job_only() {
    let scene = Scene::new(
        "sleep 60 & echo $! > \"$here/ids\"\nsetsid sleep 60 & echo $! >> \"$here/ids\"\n\
         echo $$ >> \"$here/ids\"\nsleep 60\n",
    );
    let mut other = sh("exec sleep 60");
    let mut other = other.env(OWNERSHIP_VAR, "job2").spawn().unwrap();
    let started = Instant::now();
    let mut spawned = |_: i32, _: i32| Ok(());
    let result = scene.launch(&mut spawned, &Interrupts::never(), 1.0);
    let result = result.unwrap();
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(result.outcome, "INTERRUPTED", "{result:?}");
    let ids = fs::read_to_string(scene.path("ids")).unwrap();
    assert_eq!(ids.lines().count(), 3);
    for id in ids.lines() {
        until(|| !runs(id.parse().unwrap()));
    }
    assert!(other.try_wait().unwrap().is_none());
    other.kill().unwrap();
    other.wait().unwrap();
    scene.assert_no_credentials("deadline");
    let kept = fs::read_to_string(scene.path("operator/auth.json")).unwrap();
    assert_eq!(kept, OLD);
}

/// The nine options of `controller/codex_worker_job.py`: the route is its model and its effort.
fn a_launch_takes_the_options_of_a_job() {
    let mut on_spawn = |_: i32, _: i32| Ok(());
    let route = route();
    let options = LaunchOptions {
        runtime_root: Path::new("/r"),
        job_id: "j",
        operator_home: Path::new("/h"),
        cwd: Path::new("/c"),
        timeout: None,
        on_spawn: &mut on_spawn,
        route: &route,
        workflow_metadata: true,
    };
    // Does not compile when there is another one.
    let LaunchOptions {
        runtime_root: _,
        job_id: _,
        operator_home: _,
        cwd: _,
        timeout,
        on_spawn: _,
        route: ResolvedRoute { model, effort, .. },
        workflow_metadata,
    } = options;
    assert_eq!(model.as_deref(), Some(DEFAULT_MODEL));
    assert_eq!(effort.as_deref(), Some(DEFAULT_EFFORT));
    assert!(timeout.is_none() && workflow_metadata);
}

fn codex_has_no_worker_role() {
    assert!(harness::for_role("codex", "worker").is_err());
    assert!(harness::for_role("claude-code", "worker").is_ok());
}
