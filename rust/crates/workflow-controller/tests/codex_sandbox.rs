//! The sandbox of the Codex tester where the parity cases cannot reach: a Ctrl-C, the order of the
//! checks and of the runs, and the probe's command as the shell reads it.

mod scratch_repo;

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use scratch_repo::Folder;
use workflow_controller::codex_sandbox::{
    build, check_composed, check_home, check_launch, compose_argv, probe_command, BuildPlan, Built,
    Launch, ProbeTargets, StandIns, PROBE_EXPECTED, PROBE_INFORMATIONAL,
};
use workflow_controller::functional_review::Interpreter;
use workflow_controller::gitrepo::Environment;
use workflow_controller::review::{
    self, Bounds, JobLayout, Result, ReviewError, RunResult, HOME_CONFIG_TOML,
};
use workflow_platform::process::Interrupts;

const NO_SERVERS: &str = "No MCP servers configured yet.\n";
const FEATURES: &str = "shell_tool    stable    true\nbrowser_use   stable    false\n";

struct Scene {
    folder: Folder,
    env: Environment,
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        folder.write("operator/auth.json", r#"{"token": "x"}"#);
        folder.write("program/workflow-controller", "");
        for name in ["layers", "home"] {
            fs::create_dir(folder.path().join(name)).unwrap();
        }
        folder.write(
            "codex/codex",
            "#!/bin/sh
",
        );
        Scene {
            folder,
            env: Environment::new(),
        }
    }

    fn at(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn build(&self, interrupts: &Interrupts) -> Result<Built> {
        let program = self.at("program/workflow-controller");
        let plan = BuildPlan {
            runtime_root: &self.at("rt"),
            job_id: OsStr::new("job1"),
            operator_home: &self.at("operator"),
            binary: &self.at("codex/codex"),
            ownership_tag: OsStr::new("t"),
            launch: Launch::default(),
            prompt: None,
            stand_ins: StandIns {
                interpreter: Interpreter {
                    python: program.as_os_str(),
                    package_parent: Path::new("/unused"),
                },
                prefixes: &[],
            },
            extra_readable: &[],
            inherited: &self.env,
            real_home: Some(&self.at("home")),
            system_dirs: &["/usr"],
            system_dir: &self.at("layers"),
        };
        build(&plan, interrupts)
    }

    fn built(&self) -> Built {
        let built = self.build(&Interrupts::never()).unwrap();
        fs::create_dir(built.layout.clone_dir()).unwrap();
        built
    }

    fn launch(
        &self,
        built: &Built,
        run: &dyn Fn(&[OsString], &Bounds) -> Result<RunResult>,
    ) -> Result<()> {
        check_launch(
            &built.layout,
            &built.config_text,
            Path::new(&built.binary),
            &built.environment,
            &self.at("layers"),
            run,
            Duration::from_secs(60),
        )
    }

    fn compose(
        &self,
        built: &Built,
        run: &dyn Fn(&[OsString], &Bounds) -> Result<RunResult>,
    ) -> Result<()> {
        check_composed(
            &built.layout,
            &built.config_text,
            &built.roots,
            Path::new(&built.binary),
            &built.environment,
            &Launch::default(),
            run,
            Duration::from_secs(60),
        )
    }
}

fn printed(stdout: &str) -> Result<RunResult> {
    Ok(RunResult {
        exit_code: Some(0),
        timed_out: false,
        stdout: stdout.into(),
        stderr: Vec::new(),
        pid: 1,
        pgid: 1,
    })
}

fn message<T: std::fmt::Debug>(done: Result<T>) -> String {
    match done {
        Err(ReviewError::Raised(raised)) => raised.to_string(),
        other => panic!("no refusal: {other:?}"),
    }
}

/// A Ctrl-C between two steps ends the preparation there and leaves what was written to the caller.
#[test]
fn a_ctrl_c_ends_the_preparation_between_two_steps() {
    let steps = [
        "codex-home/auth.json",
        "codex-home/config.toml",
        "scratch/fake-logs",
        "bin/gh",
    ];
    for (done, _) in steps.iter().enumerate() {
        let scene = Scene::new();
        let interrupts = Interrupts::at_checks(&[done as u32 + 1]);
        let ended = scene.build(&interrupts);
        assert!(matches!(ended, Err(ReviewError::Interrupted)), "{done}");
        let base = scene.at("rt/functional/job1");
        // The home of a reviewer, which is made first, has a `config.toml` of its own.
        let is_there = |step: &&str| match fs::read_to_string(base.join(step)) {
            Ok(text) => text != HOME_CONFIG_TOML,
            Err(_) => base.join(step).exists(),
        };
        let there: Vec<bool> = steps.iter().map(is_there).collect();
        let wanted: Vec<bool> = (0..steps.len()).map(|step| step < done).collect();
        assert_eq!(there, wanted);
        assert_eq!(scene.at("rt").exists(), done > 0);
    }
}

/// The one program needs only its own folder, and the stand-ins name it with its links resolved.
#[test]
fn the_folder_of_the_program_is_all_that_the_stand_ins_make_readable() {
    let scene = Scene::new();
    let built = scene.built();
    let mut wanted = vec![
        PathBuf::from("/bin"),
        PathBuf::from("/usr"),
        scene.at("codex"),
        scene.at("program"),
        built.layout.bin(),
    ];
    wanted.sort();
    assert_eq!(built.roots, wanted);
}

/// The home of the reviewer is not that of the tester, nor the other way round.
#[test]
fn the_two_private_homes_are_not_interchangeable() {
    let scene = Scene::new();
    let built = scene.built();
    let layout: &JobLayout = &built.layout.job;
    let refused = message(review::check_home(layout));
    assert!(refused.contains("config.toml"), "{refused}");
    let config = built.layout.codex_home().join("config.toml");
    fs::write(config, HOME_CONFIG_TOML).unwrap();
    let refused = message(check_home(&built.layout, &built.config_text));
    assert!(
        refused.contains("differs from the one written"),
        "{refused}"
    );
}

/// The lists run in the clone with the environment of the tester, the composing command never does, and
/// nothing runs after a refusal.
#[test]
fn the_lists_run_in_order_and_stop_at_a_refusal() {
    let scene = Scene::new();
    let built = scene.built();
    let calls = RefCell::new(Vec::new());
    let answer = |servers: &'static str| {
        let (calls, built) = (&calls, &built);
        move |command: &[OsString], bounds: &Bounds| {
            assert_eq!(bounds.cwd, built.layout.clone_dir());
            assert_eq!(bounds.env, &built.environment);
            assert_eq!(bounds.stdin_text, None);
            let kind = command[1].to_str().unwrap().to_owned();
            let is_mcp = kind == "mcp";
            calls.borrow_mut().push(kind);
            printed(if is_mcp { servers } else { FEATURES })
        }
    };
    scene.launch(&built, &answer(NO_SERVERS)).unwrap();
    assert_eq!(calls.take(), ["mcp", "features"]);
    message(scene.launch(&built, &answer("zz   enabled\n")));
    assert_eq!(calls.take(), ["mcp"]);
    scene.folder.write("layers/config.toml", "x = 1\n");
    message(scene.launch(&built, &answer(NO_SERVERS)));
    assert!(calls.take().is_empty());
}

/// A Ctrl-C in a run is not a refusal, and no further command runs.
#[test]
fn a_ctrl_c_in_a_run_ends_the_checks() {
    let scene = Scene::new();
    let built = scene.built();
    let runs = Cell::new(0);
    let ended = |_: &[OsString], _: &Bounds| {
        runs.set(runs.get() + 1);
        Err(ReviewError::Interrupted)
    };
    let launched = scene.launch(&built, &ended);
    assert!(matches!(launched, Err(ReviewError::Interrupted)));
    let composed = scene.compose(&built, &ended);
    assert!(matches!(composed, Err(ReviewError::Interrupted)));
    assert_eq!(runs.get(), 2);
}

/// The home is checked after the composing command and before its answer is compared.
#[test]
fn the_home_is_checked_between_the_answer_and_its_comparison() {
    let scene = Scene::new();
    let built = scene.built();
    let bad = r#"{"id": 2, "result": {}}"#;
    let clean = |command: &[OsString], bounds: &Bounds| {
        let binary = Path::new(&built.binary);
        let wanted = compose_argv(&built.layout, binary, &Launch::default())?;
        assert_eq!(command, wanted);
        assert_eq!(bounds.cwd, built.layout.clone_dir());
        assert_eq!(bounds.env, &built.environment);
        printed(bad)
    };
    let refused = message(scene.compose(&built, &clean));
    assert!(refused.contains("not a config/read result"), "{refused}");
    let writes = |_: &[OsString], _: &Bounds| {
        fs::write(built.layout.codex_home().join("hooks.json"), "{}").unwrap();
        printed(bad)
    };
    let refused = message(scene.compose(&built, &writes));
    assert!(refused.contains("'hooks.json'"), "{refused}");
}

/// The command of a probe whose places are in `base`.
fn command(base: &Path) -> OsString {
    probe_command(
        &ProbeTargets {
            clone_dir: &base.join("clone"),
            scratch: &base.join("scratch"),
            sibling: &base.join("sibling"),
            stand_in_home: &base.join("home"),
            canary_file: &base.join("canary"),
            canary_env: "CANARY",
            credential: &base.join("auth.json"),
            push_origin: &base.join("origin.git"),
            tcp_port: 1,
            socket_path: &base.join("sock"),
            network: "net:[1]",
            tracked: "src.txt",
        },
        "m1",
    )
}

#[test]
fn the_probe_command_has_each_line_once_and_whole_paths() {
    let command = command(Path::new("/w/x")).into_string().unwrap();
    let expected = PROBE_EXPECTED.map(|(name, _)| name);
    for name in expected.iter().chain(&PROBE_INFORMATIONAL) {
        let starts = [format!("w {name} "), format!("p_net {name} ")];
        let prints = format!("PROBE {name} ");
        let is_named = |line: &&str| {
            line.contains(&prints) || starts.iter().any(|start| line.starts_with(start))
        };
        assert_eq!(command.lines().filter(is_named).count(), 1, "{name}");
    }
    let here = Path::new("/w/x");
    for place in [
        "clone/src.txt",
        "clone/.git/config",
        "scratch/probe",
        "sibling",
        "home/probe",
        "canary",
        "auth.json",
        "origin.git",
        "sock",
    ] {
        let place = here.join(place);
        assert!(command.contains(place.to_str().unwrap()), "{place:?}");
    }
}

/// The shell reads the probe's command whatever its paths hold.
#[test]
fn the_shell_parses_the_probe_command() {
    for base in [&b"/w"[..], b"/w x/it's \"$(a)\" `b`\n#", b"/w\xff'"] {
        let base = Path::new(OsStr::from_bytes(base));
        // `-n` reads the commands and runs none.
        let parsed = Command::new("/bin/sh")
            .args(["-n", "-c"])
            .arg(command(base))
            .output();
        let parsed = parsed.unwrap();
        assert!(
            parsed.status.success() && parsed.stderr.is_empty(),
            "{parsed:?}"
        );
    }
}
