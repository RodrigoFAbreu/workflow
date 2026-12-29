//! The run of the functional tester as Codex: what stays after a Ctrl-C at any check, a panic, an
//! error and a deadline. The outcomes, the breaches and the refusals are in the parity cases.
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

use workflow_controller::codex_sandbox::{Launch, StandIns};
use workflow_controller::codex_tester::{launch_codex_functional, CodexFunctionalPlan};
use workflow_controller::functional_review as fr;
use workflow_controller::gitrepo::Environment;
use workflow_controller::review::{self, LaunchResult, OnSpawn};
use workflow_controller::value::Value;
use workflow_core::errors::WorkflowError;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use codex_scene::{make_codex, NEW, OLD};
use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    a_ctrl_c_at_any_check_leaves_no_sandbox,
    a_panic_leaves_no_sandbox_and_returns_the_credentials,
    an_error_or_a_ctrl_c_in_the_run_returns_the_credentials,
    a_deadline_ends_the_descendants,
    the_processes_carry_the_tag_of_the_job,
];

const JOB: &str = "job";
const LONG: Duration = Duration::from_secs(20);

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

const SAYS_OK: &str = "echo ok > \"$CODEX_HOME/../verdict.md\"\n";

/// A repository with a checklist, a verified build, the operator's home and a runtime root.
struct Scene {
    dir: Dir,
}

impl Scene {
    fn new(turn: &str) -> Self {
        let scene = Self { dir: Dir::new() };
        let script = r##"
            set -e
            export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
            mkdir -p repo/docs; cd repo; git init -q -b main
            printf '# M\n\n## Functional review checklist\n\n1. Run it.\n' > docs/ACTIVE_MILESTONE.md
            git add -A; git -c user.name=t -c user.email=t@invalid commit -q -m one"##;
        let status = sh(script).current_dir(&scene.dir.0).status().unwrap();
        assert!(status.success());
        let base = scene.path("rt/functional").join(JOB);
        make_codex(&scene.dir.0, &base, "tester", turn);
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    fn launch(
        &self,
        spawned: OnSpawn,
        (interrupts, timeout): (&Interrupts, Duration),
    ) -> (fr::Result<()>, LaunchResult) {
        let never = Interrupts::never();
        let candidate = fr::capture_candidate(&self.path("repo"), "HEAD", None, &never).unwrap();
        let flows = fr::candidate_flows(&candidate, &never).unwrap();
        let binary = self.path("p/bin/codex").display().to_string();
        let program = self.path("program/workflow-controller");
        let plan = CodexFunctionalPlan {
            candidate: &candidate,
            flows: &flows,
            runtime_root: &self.path("rt"),
            job_id: JOB,
            work_item_id: "item",
            operator_home: &self.path("operator"),
            binary: &binary,
            launch: Launch::default(),
            timeout,
            stand_ins: StandIns {
                interpreter: fr::Interpreter {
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
        let mut out = LaunchResult::default();
        let ended = launch_codex_functional(&plan, Some(spawned), &mut out);
        (ended, out)
    }

    /// Codex refreshes its credentials.
    fn refresh(&self) {
        let copy = self.path("rt/functional").join(JOB);
        fs::write(copy.join("codex-home/auth.json"), NEW).unwrap();
    }

    fn credentials(&self) -> String {
        fs::read_to_string(self.path("operator/auth.json")).unwrap()
    }

    fn assert_no_sandbox(&self, case: &str) {
        let left = fs::read_dir(self.path("rt/functional")).map_or(0, |entries| entries.count());
        assert_eq!(left, 0, "{case}");
    }
}

fn a_ctrl_c_at_any_check_leaves_no_sandbox() {
    let scene = Scene::new(SAYS_OK);
    let (mut before, mut after) = (0, 0);
    // Each wait looks more than once, so a step leaves some checks out.
    for number in (1..).step_by(5) {
        let ran = Cell::new(false);
        let mut spawned = |_: i32, _: i32| {
            ran.set(true);
            Ok(())
        };
        let interrupts = Interrupts::at_checks(&[number]);
        let (ended, out) = scene.launch(&mut spawned, (&interrupts, LONG));
        match ended {
            Err(fr::ReviewError::Interrupted) => {
                scene.assert_no_sandbox(&number.to_string());
                *(if ran.get() { &mut after } else { &mut before }) += 1;
            }
            Ok(()) => {
                let outcome = Value::Str("ran".to_owned());
                assert_eq!(out.get("outcome"), Some(&outcome), "{out:?}");
                assert_eq!(out.get("keep"), Some(&Value::Bool(false)));
                let sandbox = out.sandbox.as_deref().unwrap();
                assert!(!sandbox.join("codex-home/auth.json").exists());
                assert!(sandbox.is_dir());
                review::settle_functional(&out).unwrap();
                scene.assert_no_sandbox("settled");
                break;
            }
            Err(error) => panic!("{number}: {error:?}"),
        }
    }
    assert!(before > 0 && after > 0, "{before}, {after}");
}

fn a_panic_leaves_no_sandbox_and_returns_the_credentials() {
    let scene = Scene::new(SAYS_OK);
    let mut spawned = |_: i32, _: i32| {
        scene.refresh();
        panic!("on purpose")
    };
    let ended = catch_unwind(AssertUnwindSafe(|| {
        scene.launch(&mut spawned, (&Interrupts::never(), LONG))
    }));
    assert!(ended.is_err());
    assert_eq!(scene.credentials(), NEW);
    scene.assert_no_sandbox("panic");
}

fn an_error_or_a_ctrl_c_in_the_run_returns_the_credentials() {
    let scene = Scene::new("sleep 60\n");
    for is_error in [true, false] {
        fs::write(scene.path("operator/auth.json"), OLD).unwrap();
        let mut spawned = |_: i32, _: i32| {
            scene.refresh();
            match is_error {
                true => Err(WorkflowError::builtin("ValueError", "in flight").into()),
                false => Err(review::ReviewError::Interrupted),
            }
        };
        let (ended, out) = scene.launch(&mut spawned, (&Interrupts::never(), LONG));
        match ended {
            Err(fr::ReviewError::Raised(error)) => assert_eq!(error.to_string(), "in flight"),
            Err(fr::ReviewError::Interrupted) => assert!(!is_error),
            other => panic!("{other:?}"),
        }
        // Python gives nothing of a run that ended so.
        assert_eq!(out.get("credentials"), Some(&Value::None));
        assert_eq!(scene.credentials(), NEW);
        scene.assert_no_sandbox("error");
    }
}

fn a_deadline_ends_the_descendants() {
    let scene = Scene::new(
        "sleep 60 & echo $! > \"$here/ids\"\nsetsid sleep 60 & echo $! >> \"$here/ids\"\n\
         echo $$ >> \"$here/ids\"\nsleep 60\n",
    );
    let started = Instant::now();
    let mut spawned = |_: i32, _: i32| Ok(());
    let limit = Duration::from_secs(1);
    let (ended, out) = scene.launch(&mut spawned, (&Interrupts::never(), limit));
    ended.unwrap();
    assert!(started.elapsed() < LONG);
    assert_eq!(out.get("outcome"), Some(&Value::Str("timeout".to_owned())));
    let ids = fs::read_to_string(scene.path("ids")).unwrap();
    assert_eq!(ids.lines().count(), 3);
    for id in ids.lines() {
        until(|| !runs(id.parse().unwrap()));
    }
    let sandbox = out.sandbox.as_deref().unwrap();
    assert!(!sandbox.join("codex-home/auth.json").exists());
    review::settle_functional(&out).unwrap();
    scene.assert_no_sandbox("deadline");
}

fn the_processes_carry_the_tag_of_the_job() {
    let turn = "printf %s \"$WORKFLOW_CONTROLLER_OWNERSHIP\" > \"$here/tag\"\n";
    let scene = Scene::new(&format!("{turn}{SAYS_OK}"));
    let mut spawned = |_: i32, _: i32| Ok(());
    let (ended, out) = scene.launch(&mut spawned, (&Interrupts::never(), LONG));
    ended.unwrap();
    let tag = fs::read_to_string(scene.path("tag")).unwrap();
    let mut names = tag.rsplit(':');
    assert!(names.next().unwrap().starts_with("run-"), "{tag}");
    assert_eq!(names.next(), Some(JOB), "{tag}");
    review::settle_functional(&out).unwrap();
}
