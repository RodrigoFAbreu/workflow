//! Whole commands in a scene of the parity cases: a disposable repository, a runtime root and stand-ins
//! for every program that the Controller could start. No test of it starts a real Codex, Claude or `gh`.

#![allow(dead_code)] // not every test program uses all of it

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value as Json;

use crate::own_home::OwnHome;

/// Makes the files of a run of the parity cases in the folder `scene`.
const BUILD: &str = r#"
import json, os, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import cli_step_wrappers as commands
os.umask(0o022)
commands.Scene(Path.cwd() / "scene", {}, json.loads(sys.argv[2]), None)
"#;

const PROGRAM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");
pub const SETTINGS: &str = "home/.config/workflow-controller/settings.json";
pub const STATE: &str = "repo/docs/ai-workflow/WORKFLOW_STATE.json";

/// The folder of the scene.
pub struct CommandScene(PathBuf);

/// The end of a command.
#[derive(Debug)]
pub struct Done {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

impl CommandScene {
    /// Makes the scene in `folder`, which the caller removes. `run` is what the adapter
    /// `cli_step_wrappers.py` takes.
    pub fn new(folder: &Path, run: &Json) -> Self {
        let adapters = Path::new(env!("CARGO_MANIFEST_DIR"));
        let adapters = adapters.join("../../parity/components/controller/adapters");
        let done = Command::new("python3")
            .args(["-B", "-c", BUILD])
            .arg(adapters)
            .arg(run.to_string())
            .current_dir(folder)
            .own_home(folder)
            .output()
            .unwrap();
        let problem = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "{problem}");
        let scene = CommandScene(folder.join("scene"));
        // Without what only a debugger reads: each start of a command hashes all of the program.
        scene.shell(&format!(
            "strip -o bin/workflow-controller '{PROGRAM}' || cp '{PROGRAM}' bin/workflow-controller"
        ));
        scene
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Runs `script` in the folder of the scene, up to the first command that fails.
    pub fn shell(&self, script: &str) {
        let mut shell = Command::new("sh");
        let done = shell.args(["-ec", script]).current_dir(&self.0).output();
        let done = done.unwrap();
        assert!(done.status.success(), "{script}: {done:?}");
    }

    /// `PATH` with the folders `names` of the scene, a `=` before one that stays relative, and then that of
    /// this process.
    pub fn search(&self, names: &[&str]) -> String {
        let name = |name: &&str| match name.strip_prefix('=') {
            Some(relative) => relative.to_owned(),
            None => self.path(name).display().to_string(),
        };
        let mut path: Vec<String> = names.iter().map(name).collect();
        path.push(std::env::var("PATH").unwrap());
        path.join(":")
    }

    /// The command `workflow-controller --runtime-dir rt ARGS`, in the folder of the scene. Its outputs go to
    /// the files `out` and `err`: what it leaves running can hold them open.
    pub fn command(&self, path: impl AsRef<OsStr>, args: &[&str]) -> Command {
        let file = |name: &str| fs::File::create(self.path(name)).unwrap();
        let mut command = Command::new(self.path("bin/workflow-controller"));
        command
            .args(["--runtime-dir", "rt"])
            .args(args)
            .current_dir(&self.0)
            .own_home(self.path("home"))
            .env("PATH", path)
            .env("TMPDIR", self.path("tmp"))
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("WORKFLOW_CONTROLLER_SETTINGS")
            .env_remove("WORKFLOW_CONTROLLER_WORKFLOW_MANAGER")
            .stdin(Stdio::null())
            .stdout(file("out"))
            .stderr(file("err"));
        command
    }

    pub fn run_with(&self, path: impl AsRef<OsStr>, args: &[&str]) -> Done {
        let status = self.command(path, args).status().unwrap();
        Done {
            code: status.code(),
            out: self.text("out"),
            err: self.text("err"),
        }
    }

    pub fn run(&self, args: &[&str]) -> Done {
        self.run_with(self.search(&["bin"]), args)
    }

    /// The text of a file, empty when there is none.
    pub fn text(&self, name: &str) -> String {
        let text = fs::read(self.path(name)).unwrap_or_default();
        String::from_utf8_lossy(&text).into_owned()
    }

    /// The record of the only job, once there is one that can be read.
    pub fn job(&self) -> Option<Json> {
        let listed = fs::read_dir(self.path("rt/jobs")).ok()?;
        let paths = listed.map(|entry| entry.unwrap().path());
        let paths: Vec<PathBuf> = paths
            .filter(|path| path.extension().is_some_and(|end| end == "json"))
            .collect();
        assert!(paths.len() < 2, "{paths:?}");
        serde_json::from_slice(&fs::read(paths.first()?).ok()?).ok()
    }
}
