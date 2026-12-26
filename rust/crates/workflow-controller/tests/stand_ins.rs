//! The stand-ins of `gh`, `claude`, `codex` and `ssh` in each of the four sandboxes: Codex as a worker,
//! as a reviewer and as the functional tester, and Claude as the tester. The Controller runs from its
//! copy below the runtime root, so a sandbox must let its commands start that copy.
//!
//! No test starts a real Codex or Claude. A script is in their place; `bwrap` gives its commands the
//! files that the sandbox which the Controller asked for would give them.

#![deny(unsafe_code)]

#[macro_use]
mod namespace;
mod codex_scene;
mod program;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use workflow_controller::codex_sandbox::{Launch, StandIns, SYSTEM_READ_DIRS};
use workflow_controller::codex_tester::{launch_codex_functional, CodexFunctionalPlan};
use workflow_controller::codex_worker::{launch_codex_worker, CodexWorkerPlan};
use workflow_controller::codex_worker_job::LaunchOptions;
use workflow_controller::functional_review::{self as fr, Interpreter, FAKE_PROGRAMS};
use workflow_controller::gitrepo::Environment;
use workflow_controller::review::{
    self, LaunchResult, CLAUDE_DEFAULT_MODEL, DEFAULT_EFFORT, DEFAULT_MODEL,
};
use workflow_controller::routing::ResolvedRoute;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use codex_scene::make_codex_for;
use namespace::*;
use program::write_program;

const TESTS: &[(&str, fn())] = tests![
    a_worker_of_codex_reaches_them,
    a_reviewer_of_codex_reaches_them,
    a_tester_of_codex_reaches_them,
    a_tester_of_claude_reaches_them_under_its_own_settings,
];

const JOB: &str = "job";
const RELEASE: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");

/// Runs each stand-in as a command of a session, and tells what it said, and what the launchers and
/// their logs hold. `inside.py codex FOLDER` has the profile that Codex composed, `inside.py claude
/// FOLDER SETTINGS` the settings of the run.
const INSIDE: &str = r#"
import json, os, subprocess, sys
kind, here = sys.argv[1:3]
words = ["bwrap", "--unshare-net", "--die-with-parent"]
if kind == "codex":
    config = json.load(open(f"{here}/composed"))["result"]["config"]
    rules = config["permissions"][config["default_permissions"]]["filesystem"]
    words += ["--tmpfs", "/", "--dev", "/dev", "--clearenv"]
    for path in sorted((path for path in rules if path[0] == "/"), key=len):
        words += ["--bind-try" if rules[path] == "write" else "--ro-bind-try", path, path]
    env = config["shell_environment_policy"]["set"]
    for name, value in env.items():
        words += ["--setenv", name, value]
else:
    given = sys.argv[3]
    rules = json.loads(given if given[0] == "{" else open(given).read())["sandbox"]["filesystem"]
    words += ["--ro-bind", "/", "/", "--dev", "/dev"]
    for path in rules["allowWrite"]:
        words += ["--bind-try", path, path]
    for path in rules["denyWrite"]:
        words += ["--ro-bind-try", path, path]
    for path in filter(os.path.exists, rules["denyRead"]):
        words += ["--tmpfs", path] if os.path.isdir(path) else ["--ro-bind", "/dev/null", path]
    env = os.environ
try:
    subprocess.run([*words, "true"], check=True, capture_output=True)
except (OSError, subprocess.CalledProcessError) as error:
    # Only where not even this one can be made: else the composed one is at fault.
    plain = ["bwrap", "--ro-bind", "/", "/", "--dev", "/dev", "--unshare-net", "true"]
    try:
        made = subprocess.run(plain, capture_output=True).returncode == 0
    except OSError:
        made = False
    assert not made, error.stderr
    print("no sandbox can be made here:", error, getattr(error, "stderr", b""), file=sys.stderr)
    words = ["env"]
    if kind == "codex":
        words += ["-i", *(f"{name}={value}" for name, value in env.items())]
folder = env["PATH"].split(":")[0]
with open(f"{here}/seen", "w") as seen:
    print("sandbox", words[0], file=seen)
    for name in ("gh", "claude", "codex", "ssh"):
        done = subprocess.run([*words, name, "one", "two"], capture_output=True, text=True)
        print(name, done.returncode, done.stderr.split(" (")[0], file=seen)
        print(open(f"{folder}/{name}").read(), file=seen)
    for top, _, names in os.walk(os.path.dirname(folder)):
        for name in names:
            if name.endswith(".jsonl") and "logs" in top:
                print(name, open(os.path.join(top, name)).read(), file=seen)
"#;

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

/// A repository, and the stored copy of the program below the runtime root.
struct Scene {
    dir: Dir,
    program: PathBuf,
}

impl Scene {
    fn new() -> Self {
        let dir = Dir::new();
        let script = r##"
            set -e
            export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
            mkdir -p rt etc bin home operator repo/docs; cd repo; git init -q -b main
            printf '# M\n\n## Functional review checklist\n\n1. Run it.\n' > docs/ACTIVE_MILESTONE.md
            git add -A; git -c user.name=t -c user.email=t@invalid commit -q -m one"##;
        let status = sh(script).current_dir(&dir.0).status().unwrap();
        assert!(status.success());
        fs::write(dir.0.join("inside.py"), INSIDE).unwrap();
        let folder = dir
            .0
            .join("rt/binary")
            .join(sha256_hex(&fs::read(RELEASE).unwrap()));
        fs::create_dir_all(&folder).unwrap();
        let program = folder.join("workflow-controller");
        // Another process writes it, as `write_program` says.
        let copied = Command::new("cp").arg(RELEASE).arg(&program).status();
        assert!(copied.unwrap().success());
        Self { dir, program }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    fn stand_ins(&self) -> StandIns<'_> {
        StandIns {
            interpreter: Interpreter::own_program(self.program.as_os_str()),
            prefixes: &[],
        }
    }

    /// A Codex that tries the stand-ins and then leaves its last words in `said`.
    fn codex(&self, base: &Path, role: &str, said: &str) {
        let turn = format!(
            "/usr/bin/python3 \"$here/inside.py\" codex \"$here\"\necho ok > \"$CODEX_HOME/../{said}\"\n"
        );
        let system = SYSTEM_READ_DIRS.into_iter();
        let system: Vec<&str> = system.filter(|dir| Path::new(dir).exists()).collect();
        let folder = self.program.parent().unwrap();
        make_codex_for(&self.dir.0, base, role, &turn, (folder, &system));
    }

    /// Each stand-in ran as the stored copy, refused, and wrote its line.
    fn assert_reached(&self) {
        let seen = fs::read_to_string(self.path("seen")).unwrap();
        if seen.starts_with("sandbox env") {
            eprintln!("SKIPPED: the sandbox around the stand-ins, which bwrap cannot make here");
        }
        for name in FAKE_PROGRAMS {
            let refused = format!("{name} 127 {name}: not available in the functional tester's");
            assert!(seen.contains(&refused), "{name}: {seen}");
            let logged = format!("{name}.jsonl {{\"argv\": [\"one\", \"two\"]");
            assert!(seen.contains(&logged), "{name}: {seen}");
        }
        let program = self.program.to_str().unwrap();
        assert_eq!(seen.matches(program).count(), FAKE_PROGRAMS.len(), "{seen}");
    }
}

/// A worker and a reviewer of Codex have the same launch, with another task.
fn codex_worker(role: &str, task: &str, prompt: &str) {
    let scene = Scene::new();
    let job = scene.path("rt/worker").join(JOB);
    scene.codex(&job, "worker", "last-message.md");
    let clone = sh("mkdir -p \"$0\" && git clone -q repo \"$0/tree\"")
        .arg(&job)
        .current_dir(&scene.dir.0)
        .status();
    assert!(clone.unwrap().success());
    let route = ResolvedRoute {
        role: role.to_owned(),
        model: Some(DEFAULT_MODEL.to_owned()),
        effort: Some(DEFAULT_EFFORT.to_owned()),
        single_agent: false,
        model_source: String::new(),
        effort_source: String::new(),
        harness: "codex".to_owned(),
        harness_source: String::new(),
    };
    let binary = scene.path("p/bin/codex").display().to_string();
    let plan = CodexWorkerPlan {
        task,
        prompt: Some(prompt),
        binary: &binary,
        stand_ins: scene.stand_ins(),
        inherited_env: &Environment::new(),
        real_home: Some(&scene.path("home")),
        system_dirs: &SYSTEM_READ_DIRS,
        system_dir: &scene.path("etc"),
        interrupts: &Interrupts::never(),
    };
    let options = LaunchOptions {
        runtime_root: &scene.path("rt"),
        job_id: JOB,
        operator_home: &scene.path("operator"),
        cwd: &job.join("tree"),
        timeout: Some(20.0),
        on_spawn: &mut |_, _| Ok(()),
        route: &route,
        workflow_metadata: true,
    };
    let result = launch_codex_worker(&plan, options).unwrap();
    assert_eq!(result.outcome, "SUCCESS", "{result:?}");
    scene.assert_reached();
}

fn a_worker_of_codex_reaches_them() {
    codex_worker("implementer", "/implement-checkpoint wi-1", "Do it.");
}

fn a_reviewer_of_codex_reaches_them() {
    codex_worker("plan-reviewer", "/review-plan wi-1", "Review the plan.");
}

fn a_tester_of_codex_reaches_them() {
    let scene = Scene::new();
    let base = scene.path("rt/functional").join(JOB);
    scene.codex(&base, "tester", "verdict.md");
    let never = Interrupts::never();
    let candidate = fr::capture_candidate(&scene.path("repo"), "HEAD", None, &never).unwrap();
    let plan = CodexFunctionalPlan {
        candidate: &candidate,
        flows: &fr::candidate_flows(&candidate, &never).unwrap(),
        runtime_root: &scene.path("rt"),
        job_id: JOB,
        work_item_id: "item",
        operator_home: &scene.path("operator"),
        binary: &scene.path("p/bin/codex").display().to_string(),
        launch: Launch::default(),
        timeout: LIMIT,
        stand_ins: scene.stand_ins(),
        inherited_env: &Environment::new(),
        real_home: Some(&scene.path("home")),
        system_dirs: &SYSTEM_READ_DIRS,
        system_dir: &scene.path("etc"),
        interrupts: &never,
    };
    let mut out = LaunchResult::default();
    launch_codex_functional(&plan, Some(&mut |_, _| Ok(())), &mut out).unwrap();
    scene.assert_reached();
}

fn a_tester_of_claude_reaches_them_under_its_own_settings() {
    let scene = Scene::new();
    let credentials = r#"{"claudeAiOauth": {"accessToken": "t"}}"#;
    fs::write(scene.path("operator/.credentials.json"), credentials).unwrap();
    let here = scene.dir.0.display();
    let script = format!(
        r#"#!/bin/sh
settings=
for arg; do case $last in --settings) settings=$arg ;; esac; last=$arg; done
cat > /dev/null
/usr/bin/python3 '{here}/inside.py' claude '{here}' "$settings"
echo '{{"type": "system", "subtype": "init", "session_id": "s", "tools": ["Bash"], "mcp_servers": [], "model": "{CLAUDE_DEFAULT_MODEL}", "permissionMode": "dontAsk", "slash_commands": [], "apiKeySource": "none", "skills": [], "plugins": []}}'
echo '{{"type": "result", "subtype": "success", "is_error": false, "result": "ok", "total_cost_usd": 0.5, "usage": {{"input_tokens": 3, "output_tokens": 4}}}}'
"#
    );
    write_program(&scene.path("bin/claude"), &script);
    let never = Interrupts::never();
    let candidate = fr::capture_candidate(&scene.path("repo"), "HEAD", None, &never).unwrap();
    let plan = review::FunctionalPlan {
        candidate: &candidate,
        flows: &fr::candidate_flows(&candidate, &never).unwrap(),
        runtime_root: &scene.path("rt"),
        job_id: JOB,
        work_item_id: "item",
        operator_home: &scene.path("operator"),
        binary: &scene.path("bin/claude").display().to_string(),
        model: CLAUDE_DEFAULT_MODEL,
        effort: Some("medium"),
        timeout: LIMIT,
        interpreter: scene.stand_ins().interpreter,
        tmp_roots: &["/var/tmp".into()],
        probe: Some(&|_: &Path| Ok(())),
        system_dir: Some(&scene.path("etc")),
        inherited_env: &Environment::new(),
        interrupts: &never,
    };
    let mut out = LaunchResult::default();
    review::launch_functional(&plan, Some(&mut |_, _| Ok(())), &mut out).unwrap();
    scene.assert_reached();
    review::settle_functional(&out).unwrap();
}
