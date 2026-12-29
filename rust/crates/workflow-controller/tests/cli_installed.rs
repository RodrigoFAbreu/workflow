//! An installed program and the checkout beside it: `tests/test_packaged_runtime.py`. It lies in the
//! work tree of a checkout that has moved on, or the checkout is renamed or gone. Every command then
//! says what the program was built from, keeps its state outside the checkout, and starts a worker.
//! A program of which a byte was edited does so too, where Python refuses (D-032).
//!
//! Each test runs in a namespace of its own (`tests/namespace`), which ends with every process in
//! it. No test starts a real Codex or Claude.

#![deny(unsafe_code)]

#[macro_use]
mod namespace;
mod own_home;

use own_home::OwnHome;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Output, Stdio};

use serde_json::{json, Value as Json};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_platform::process::start_launcher_if_asked;

use namespace::*;

const TESTS: &[(&str, fn())] = tests![
    a_program_inside_a_checkout_that_moved_on_keeps_its_own_identity,
    a_program_works_when_the_checkout_is_renamed_or_gone,
    a_program_that_was_edited_runs_and_records_its_own_bytes,
    a_file_that_the_controller_inherited_goes_to_no_program,
];

/// Built as the release v1.35.3 of this commit.
const RELEASE: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");
const COMMIT: &str = "ffbdf8d8d2c59068ffa7e754994132f98ae5ad9c";

/// Makes the files of a run of the parity cases in the folder `scene`.
const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import cli_step_wrappers as commands
os.umask(0o022)
commands.Scene(Path.cwd() / "scene", {}, json.loads(sys.argv[2]), None)
"#;

/// A checkout of the Controller's source: its version, its generation and a commit.
const CHECKOUT: &str = r#"
set -e
mkdir -p clone/controller
printf '[project]\nname = "workflow-controller"\nversion = "1.35.3"\n' > clone/pyproject.toml
echo '{"schema_version": 1, "generation": 1}' > clone/controller/GENERATION.json
echo '# one' > clone/controller/cli.py
git init -q --template= clone
git -C clone add -A
git -C clone -c user.name=t -c user.email=t@example.invalid commit -q -m one
"#;

/// The checkout moves on: another version, a newer generation and a changed module.
const MOVE_ON: &str = r#"
set -e
sed -i 's/1\.35\.1/9.9.9/' clone/pyproject.toml
echo '{"schema_version": 1, "generation": 2}' > clone/controller/GENERATION.json
echo '# two' > clone/controller/cli.py
git -C clone -c user.name=t -c user.email=t@example.invalid commit -q -a -m two
"#;

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

struct Scene(Dir);

impl Scene {
    fn new() -> Self {
        let dir = Dir::new();
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let adapters = adapters.join("../../parity/components/controller/adapters");
        let done = Command::new("python3")
            .args(["-B", "-c", BUILD])
            .arg(adapters)
            .arg(json!({"claude": "turn; eof\n"}).to_string())
            .current_dir(&dir.0)
            .own_home(&dir.0)
            .output()
            .unwrap();
        assert!(done.status.success(), "{}", text(&done.stderr));
        let scene = Scene(dir);
        scene.sh(CHECKOUT);
        scene
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0 .0.join("scene").join(name)
    }

    fn sh(&self, script: &str) {
        let done = sh(script).current_dir(self.path("")).output().unwrap();
        assert!(done.status.success(), "{}", text(&done.stderr));
    }

    /// Installs the program without what only a debugger reads: each start of a command hashes all
    /// of it. Another process writes it, else a child of this one could have it open.
    fn install(&self, folder: &str) -> PathBuf {
        let program = self.path(folder).join("workflow-controller");
        let script = "mkdir -p \"$(dirname \"$2\")\"; strip -o \"$2\" \"$1\" || cp \"$1\" \"$2\"";
        let mut command = Command::new("sh");
        let done = command.args(["-c", script, "sh", RELEASE]).arg(&program);
        assert!(done.status().unwrap().success());
        program
    }

    fn run(&self, program: &Path, args: &[&str]) -> Output {
        let path = std::env::var("PATH").unwrap();
        Command::new(program)
            .args(args)
            .current_dir(self.path(""))
            .own_home(self.path("home"))
            .env("XDG_STATE_HOME", self.path("state"))
            .env("PATH", format!("{}:{path}", self.path("bin").display()))
            .env("TMPDIR", self.path("tmp"))
            .env_remove("WORKFLOW_CONTROLLER_HOME")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// The output of a command that succeeds.
    fn told(&self, program: &Path, args: &[&str]) -> String {
        let done = self.run(program, args);
        assert_eq!(
            done.status.code(),
            Some(0),
            "{args:?}: {}",
            text(&done.stderr)
        );
        text(&done.stdout)
    }

    fn json(&self, name: &str) -> Json {
        serde_json::from_slice(&fs::read(self.path(name)).unwrap()).unwrap()
    }

    /// Every command says what the program was built from, and has its state below `state`.
    fn works(&self, program: &Path) {
        let shown = format!("binary (release v1.35.3; built from {})", &COMMIT[..12]);
        assert_eq!(
            self.told(program, &["--version"]),
            format!("workflow-controller 1.35.3\nruntime: {shown}\n")
        );

        let root = self.path("state/workflow-controller");
        let status = self.told(program, &["status"]);
        let first = format!("controller: workflow-controller 1.35.3 -- {shown}");
        assert_eq!(status.lines().next(), Some(first.as_str()));
        let nothing = format!(
            "no Controller runtime state at {} (ladder row 4)",
            root.display()
        );
        assert!(status.contains(&nothing), "{status}");
        let identity = "state/workflow-controller/identity.json";
        self.is_the_build(&self.json(identity)["controller_runtime"], &Json::Null);
        assert_eq!(self.json(identity)["source_commit"], COMMIT);

        for command in ["inspect", "explain"] {
            let target = self.told(program, &["--json", command, "repo"]);
            let target: Json = serde_json::from_str(&target).unwrap();
            self.is_the_build(&target["controller"], &Json::Null);
        }

        self.step(program, &[], "state/workflow-controller");
        self.is_the_build(&self.json(identity)["controller_runtime"], &json!(1));
        self.step(program, &["--runtime-dir", "named"], "named");
    }

    /// A step starts one worker, whose job has the identity of the build.
    fn step(&self, program: &Path, options: &[&str], root: &str) -> Json {
        let count = || fs::read_to_string(self.path("work/n")).unwrap_or_default();
        let before: i32 = count().trim().parse().unwrap_or(0);
        self.told(program, &[options, &["step", "repo"]].concat());
        assert_eq!(count().trim(), (before + 1).to_string());
        let jobs = fs::read_dir(self.path(root).join("jobs")).unwrap();
        let jobs: Vec<PathBuf> = jobs
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.extension().is_some_and(|end| end == "json"))
            .collect();
        assert_eq!(jobs.len(), 1, "{jobs:?}");
        let job: Json = serde_json::from_slice(&fs::read(&jobs[0]).unwrap()).unwrap();
        assert_eq!(job["status"], "FINISHED", "{job}");
        assert_eq!(job["worker_outcome"], "SUCCESS");
        assert_eq!(job["controller_source_commit"], COMMIT);
        self.is_the_build(&job["controller_runtime"], &json!(1));
        // Nothing takes the newer generation of the checkout for an update of the program.
        assert!(!self.path(root).join("handoff.json").exists());
        job
    }

    fn is_the_build(&self, block: &Json, generation: &Json) {
        assert_eq!(block["runtime_kind"], "binary", "{block}");
        assert_eq!(block["version"], "1.35.3");
        assert_eq!(block["source_commit"], COMMIT);
        assert_eq!(block["generation"], *generation);
    }

    /// The folders that a Controller run from a checkout keeps its state in.
    fn states_of_a_checkout(&self) -> String {
        let done = sh("find . -name .controller")
            .current_dir(self.path(""))
            .output();
        text(&done.unwrap().stdout)
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// `VenvInsideCheckoutTest` and `CheckoutModifiedTest`
fn a_program_inside_a_checkout_that_moved_on_keeps_its_own_identity() {
    let scene = Scene::new();
    let program = scene.install("clone/.venv/bin");
    scene.sh("test \"$(git -C clone/.venv/bin rev-parse --show-prefix)\" = .venv/bin/");
    scene.sh(MOVE_ON);
    scene.works(&program);
    assert_eq!(scene.states_of_a_checkout(), "");
}

/// As Python's `close_fds`: whoever starts the Controller may have files open that are not for the
/// programs it runs.
fn a_file_that_the_controller_inherited_goes_to_no_program() {
    let scene = Scene::new();
    let program = scene.install("installed");
    let git = "#!/bin/sh\necho \"called $(readlink /proc/$$/fd/9)\" >> \"$CALLS_OF_GIT\"\nexit 1\n";
    fs::create_dir_all(scene.path("first")).unwrap();
    fs::write(scene.path("first/git"), git).unwrap();
    scene.sh("chmod 755 first/git; mkdir -p state home");
    scene.sh(&format!(
        "export CALLS_OF_GIT=$PWD/calls HOME=$PWD/home XDG_STATE_HOME=$PWD/state PATH=$PWD/first:$PATH
         exec 9> inherited; '{}' inspect clone > /dev/null 2>&1 || true",
        program.display()
    ));
    let calls = fs::read_to_string(scene.path("calls")).unwrap();
    assert!(calls.lines().count() > 0);
    assert!(calls.lines().all(|line| line == "called "), "{calls}");
}

/// `CheckoutRenamedTest` and `CheckoutAbsentTest`
fn a_program_works_when_the_checkout_is_renamed_or_gone() {
    for script in ["mv clone clone-renamed", "rm -r clone"] {
        let scene = Scene::new();
        let program = scene.install("installed");
        scene.sh(script);
        scene.works(&program);
        assert_eq!(scene.states_of_a_checkout(), "");
    }
}

/// `TamperedInstallTest` ends otherwise here (D-032): Python compares its files with the list of its
/// package and starts no worker. This program has no such list. It runs with the edited byte, and the
/// job names the SHA-256 of the bytes that ran.
fn a_program_that_was_edited_runs_and_records_its_own_bytes() {
    let scene = Scene::new();
    let program = scene.install("installed");
    let step = |root| {
        let job = scene.step(&program, &["--runtime-dir", root], root);
        let digest = sha256_hex(&fs::read(&program).unwrap());
        assert_eq!(job["controller_runtime"]["tree_digest"], digest);
        digest
    };
    let installed = step("installed-state");
    let words = "no Controller runtime state at";
    let status = |root| scene.told(&program, &["--runtime-dir", root, "status"]);
    assert!(status("one").contains(words));

    scene.sh(&format!(
        "LC_ALL=C sed -i 's/{words}/N{}/' installed/workflow-controller",
        &words[1..]
    ));
    assert!(status("two").contains("No Controller runtime state at"));
    assert_ne!(step("edited-state"), installed);
}
