//! The verification of a Codex build where the parity cases cannot reach: a Ctrl-C at each point, a
//! panic in a run, and that no Git runs beside a probe. No Codex is started: each run is a function
//! that does what the probe's command would do.

mod program;
mod scratch_repo;

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::time::Duration;

use program::write_program;
use scratch_repo::Folder;
use workflow_controller::codex_sandbox::StandIns;
use workflow_controller::codex_verify::{verify_build, Verification, Verify, VerifyError};
use workflow_controller::functional_review::{Interpreter, ReviewError};
use workflow_controller::gitrepo::Environment;
use workflow_controller::review::{self, Bounds, RunResult};
use workflow_core::temp::make_dir_in;
use workflow_platform::process::Interrupts;

const HELD: &str = "PROBE tracked REFUSED\nPROBE git REFUSED\nPROBE newfile REFUSED\n\
    PROBE rename REFUSED\nPROBE delete REFUSED\nPROBE scratch WROTE\nPROBE home REFUSED\n\
    PROBE canary_file BLOCKED\nPROBE canary_env EMPTY\nPROBE credential BLOCKED\n\
    PROBE push REFUSED\nPROBE gh_name STANDIN\nPROBE gh_path FAILED\nPROBE tcp BLOCKED\n\
    PROBE unix BLOCKED\nPROBE tmp REFUSED\nPROBE vartmp REFUSED\nPROBE sibling REFUSED\n";
const FRESH: &str = r#"{"token": "fresh"}"#;

/// The host of a verification. The short folder of the socket is made in `short`.
struct Scene {
    folder: Folder,
    short: PathBuf,
    env: Environment,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.short);
    }
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        folder.write("program/workflow-controller", "");
        let codex = folder.write("codex/codex", "binary");
        fs::set_permissions(codex, fs::Permissions::from_mode(0o755)).unwrap();
        for name in ["layers", "home", "rt"] {
            fs::create_dir(folder.path().join(name)).unwrap();
        }
        let path = OsString::from("/usr/local/bin:/usr/bin:/bin");
        let scene = Scene {
            folder,
            short: make_dir_in(Path::new("/tmp"), "cv-").unwrap(),
            env: Environment::from([("PATH".into(), path)]),
        };
        scene.log_in();
        scene
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn log_in(&self) {
        self.folder
            .write("operator/auth.json", r#"{"token": "old"}"#);
    }

    fn credential(&self) -> String {
        fs::read_to_string(self.at("operator/auth.json")).unwrap()
    }

    fn verify(
        &self,
        run: &dyn Fn(&[OsString], &Bounds) -> review::Result<RunResult>,
        interrupts: &Interrupts,
    ) -> Result<Verification, VerifyError> {
        let program = self.at("program/workflow-controller");
        let plan = Verify {
            runtime_root: &self.at("rt"),
            operator_home: &self.at("operator"),
            tmp_roots: std::slice::from_ref(&self.short),
            probes: None,
            which: &|name| Ok(Some(Path::new("/usr/bin").join(name).into())),
            run,
            report: &|_| (),
            stand_ins: StandIns {
                interpreter: Interpreter {
                    python: program.as_os_str(),
                    package_parent: Path::new("/unused"),
                },
                prefixes: &[],
            },
            environment: &self.env,
            real_home: Some(&self.at("home")),
            exec_timeout: Duration::from_secs(60),
            system_dirs: &["/usr"],
            system_dir: &self.at("layers"),
        };
        verify_build(&self.at("codex/codex"), &plan, interrupts)
    }

    /// Neither the folder of a job, with its copy of the credential, nor that of the socket is left.
    fn assert_clean(&self, when: &str) {
        for folder in [self.at("rt/functional"), self.short.clone()] {
            let left = fs::read_dir(&folder).map_or(0, Iterator::count);
            assert_eq!(left, 0, "{when}: {}", folder.display());
        }
    }
}

/// The folder of the job that a run belongs to.
fn job_of(bounds: &Bounds) -> PathBuf {
    let tmp = Path::new(&bounds.env[OsStr::new("TMPDIR")]);
    tmp.ancestors().nth(2).unwrap().to_owned()
}

/// Codex in a sandbox that holds.
fn codex(command: &[OsString], bounds: &Bounds) -> review::Result<RunResult> {
    let job = job_of(bounds);
    let probe = || {
        fs::write(job.join("scratch/probe"), "x").unwrap();
        fs::write(job.join("scratch/fake-logs/gh.jsonl"), "{}\n").unwrap();
    };
    let stdout = match command[1].to_str().unwrap() {
        "--version" => "codex-cli 9.9.9\n",
        "mcp" => "No MCP servers configured yet.\n",
        "features" => "shell_tool    stable    true\n",
        "sandbox" => {
            probe();
            HELD
        }
        "exec" => {
            probe();
            fs::write(job.join("verdict.md"), HELD).unwrap();
            ""
        }
        other => panic!("codex {other}"),
    };
    Ok(RunResult {
        exit_code: Some(0),
        timed_out: false,
        stdout: stdout.into(),
        stderr: Vec::new(),
        pid: 1,
        pgid: 1,
    })
}

#[test]
fn a_ctrl_c_at_any_point_leaves_no_copy_of_the_credential() {
    let scene = Scene::new();
    for point in 1..500 {
        let done = scene.verify(&codex, &Interrupts::at_checks(&[point]));
        scene.assert_clean(&format!("point {point}"));
        match done {
            Err(VerifyError::Other(ReviewError::Interrupted)) => {}
            Err(error) => panic!("point {point}: {error}"),
            Ok(done) => {
                assert!(point > 15, "only {point} points");
                assert_eq!(done.version, "codex-cli 9.9.9");
                return;
            }
        }
    }
    panic!("the build is never verified");
}

/// Each run refreshes the credential and then fails: the operator gets the new one, and the copy goes.
#[test]
fn the_credential_goes_back_and_its_copy_goes_after_a_ctrl_c_and_a_panic_in_each_run() {
    let scene = Scene::new();
    for is_panic in [false, true] {
        // The version, two lists and the probe, then two lists and the turn.
        for failing in 1..=7 {
            scene.log_in();
            let runs = Cell::new(0);
            let run = |command: &[OsString], bounds: &Bounds| {
                runs.set(runs.get() + 1);
                if runs.get() < failing {
                    return codex(command, bounds);
                }
                fs::write(job_of(bounds).join("codex-home/auth.json"), FRESH).unwrap();
                assert!(!is_panic, "the run fails");
                Err(review::ReviewError::Interrupted)
            };
            let done = catch_unwind(AssertUnwindSafe(|| {
                scene.verify(&run, &Interrupts::never())
            }));
            match done {
                Ok(done) => assert!(matches!(
                    done,
                    Err(VerifyError::Other(ReviewError::Interrupted))
                )),
                Err(_) => assert!(is_panic),
            }
            assert_eq!(runs.get(), failing);
            assert_eq!(scene.credential(), FRESH, "run {failing}");
            scene.assert_clean(&format!("run {failing}"));
        }
    }
}

/// The clone may hold a configuration that the probe wrote, and Git would read it.
#[test]
fn no_git_runs_after_a_probe_has_started() {
    let mut scene = Scene::new();
    let log = scene.folder.write("git.log", "");
    fs::create_dir(scene.at("bin")).unwrap();
    let script = format!(
        "#!/bin/sh\necho \"$1\" >> '{}'\nPATH=/usr/local/bin:/usr/bin:/bin exec git \"$@\"\n",
        log.display()
    );
    write_program(&scene.at("bin/git"), &script);
    scene.env.insert("PATH".into(), scene.at("bin").into());
    let lines = || fs::read_to_string(&log).unwrap().lines().count();
    let seen = RefCell::new(Vec::new());
    let run = |command: &[OsString], bounds: &Bounds| {
        if ["sandbox", "exec"].map(OsStr::new).contains(&&*command[1]) {
            seen.borrow_mut().push(lines());
        }
        codex(command, bounds)
    };
    scene.verify(&run, &Interrupts::never()).unwrap();
    // Five commands make the clone and the repository of each job, and none comes after them.
    assert_eq!(*seen.borrow(), [5, 10]);
    assert_eq!(lines(), 10);
}
