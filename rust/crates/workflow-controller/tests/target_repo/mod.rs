//! Shared by the tests of the private runner and of the protocol client: a target repository, and
//! calls of the parity shim, so that each run has a process and an environment of its own.
#![allow(dead_code)] // each test file uses a part

#[path = "../program/mod.rs"]
mod program;

use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

use serde_json::{json, Map, Value as Json};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::temp::{SystemTempRoot, TempRoot};

use program::write_program;

pub const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");
pub const PROTOCOL: &str = "scripts/workflow_protocol.py";
pub const NATIVE: &str = "scripts/workflow";
pub const HANDOFF: &str = "WORKFLOW_PRIVATE_EXECUTABLE";

/// What a call gave: the tag of its frame and the payload.
#[derive(Debug)]
pub struct Answer {
    pub tag: String,
    pub text: String,
}

impl Answer {
    pub fn of(output: &Output) -> Answer {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{:?}: {stderr}", output.status);
        let text = String::from_utf8(output.stdout.clone()).unwrap();
        let (tag, text) = text.split_once('\n').unwrap();
        Answer {
            tag: tag.to_owned(),
            text: text.to_owned(),
        }
    }

    pub fn json(&self) -> Json {
        assert_eq!(self.tag, "#json", "{}", self.text);
        serde_json::from_str(&self.text).unwrap()
    }

    /// The refusal's class, message and evidence.
    pub fn refusal(&self) -> (String, String, Json) {
        assert_eq!(self.tag, "#refusal", "{}", self.text);
        let mut refusal: Json = serde_json::from_str(&self.text).unwrap();
        let field = |name: &str| refusal[name].as_str().unwrap().to_owned();
        (field("class"), field("message"), refusal["evidence"].take())
    }

    pub fn reason(&self) -> String {
        let (_, _, evidence) = self.refusal();
        evidence["reason"].as_str().unwrap().to_owned()
    }

    pub fn facility(&self) -> String {
        let (_, _, evidence) = self.refusal();
        assert_eq!(evidence["reason"], "query_git_not_isolated");
        evidence["facility"].as_str().unwrap().to_owned()
    }

    pub fn stdout(&self) -> String {
        let done = self.json();
        assert_eq!(done["returncode"], 0, "{done}");
        done["stdout"].as_str().unwrap().to_owned()
    }

    pub fn is_interrupted(&self) -> bool {
        (self.tag.as_str(), self.text.as_str()) == ("#exception", "KeyboardInterrupt: ")
    }
}

/// A repository `repo` with one commit, and the folder `tmp` for the private directories.
pub struct Target {
    pub dir: PathBuf,
    pub root: PathBuf,
    pub env: Vec<(String, String)>,
}

impl Target {
    pub fn new() -> Target {
        let dir = SystemTempRoot.make_dir("controller-target-").unwrap();
        let target = Target {
            root: dir.join("repo"),
            dir,
            env: Vec::new(),
        };
        fs::create_dir(target.tmp()).unwrap();
        fs::create_dir(&target.root).unwrap();
        target.git(&["init", "-q", "--initial-branch=main"]);
        target.write("README.md", "fixture\n");
        target.commit("Initial commit");
        target
    }

    pub fn tmp(&self) -> PathBuf {
        self.dir.join("tmp")
    }

    pub fn text(&self) -> &str {
        self.root.to_str().unwrap()
    }

    /// Write a file of the repository, or an absolute path.
    pub fn write(&self, path: impl AsRef<Path>, text: impl AsRef<[u8]>) -> PathBuf {
        let path = self.root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    pub fn executable(&self, path: impl AsRef<Path>, body: &str) -> PathBuf {
        let path = self.write(path, "");
        write_program(&path, &format!("#!/bin/sh\n{body}\n"));
        path
    }

    pub fn set(&mut self, name: &str, value: impl Into<String>) {
        self.env.retain(|(known, _)| known != name);
        self.env.push((name.to_owned(), value.into()));
    }

    /// Put `folder` of the scene first on PATH.
    pub fn path_first(&mut self, folder: &Path) {
        let path = std::env::var("PATH").unwrap();
        self.set("PATH", format!("{}:{path}", folder.display()));
    }

    /// A command in the repository, without the settings of the machine or of a caller.
    pub fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy();
            if ["GIT_", "PYTHON", "WORKFLOW_"]
                .iter()
                .any(|p| text.starts_with(p))
            {
                command.env_remove(name);
            }
        }
        command
            .current_dir(&self.root)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("TMPDIR", self.tmp())
            .envs(self.env.iter().map(|(name, value)| (name, value)))
            .stdin(Stdio::null());
        command
    }

    pub fn git(&self, args: &[&str]) -> String {
        let identity = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        let output = self
            .command("git")
            .args(identity)
            .args(args)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "git {args:?}: {stderr}");
        String::from_utf8(output.stdout).unwrap()
    }

    pub fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--allow-empty", "-m", message]);
    }

    /// Start one call of the shim.
    pub fn start(&self, op: &str, args: Json, options: Json) -> Child {
        let request = json!({"op": op, "args": args, "kwargs": options});
        let mut child = self
            .command(SHIM)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(request.to_string().as_bytes()).unwrap();
        child
    }

    /// One call; nothing may stay in the folder of the private directories.
    pub fn call(&self, op: &str, args: Json, options: Json) -> Answer {
        let answer = Answer::of(&self.start(op, args, options).wait_with_output().unwrap());
        assert_eq!(self.left_behind(), Vec::<String>::new(), "{answer:?}");
        answer
    }

    pub fn left_behind(&self) -> Vec<String> {
        let entries = fs::read_dir(self.tmp()).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    /// Run `script` from a private copy.
    pub fn private(&self, script: &str, options: Json) -> Answer {
        self.private_set(json!({ "scripts/a.py": script }), options)
    }

    pub fn private_set(&self, sources: Json, options: Json) -> Answer {
        let first = sources.as_object().unwrap().keys().next().unwrap().clone();
        let args = json!(["run_in_private_copy", self.text(), sources, first, []]);
        self.call("contract.call", args, options)
    }

    pub fn in_place(&self, argv: &[&str], options: Json) -> Answer {
        let args = json!(["run_in_place", self.text(), argv]);
        self.call("contract.call", args, options)
    }

    pub fn protocol(&self, name: &str, args: &[Json], options: Json) -> Answer {
        let mut all = vec![json!(name), json!(self.text())];
        all.extend_from_slice(args);
        self.call("protocol.call", Json::Array(all), options)
    }

    /// Write the scripts and an installation record with their digests.
    pub fn install(&self, scripts: &[(&str, &str)]) {
        let mut managed = Map::new();
        for (path, text) in scripts {
            self.write(path, text);
            let entry = json!({ "sha256": sha256_hex(text.as_bytes()) });
            managed.insert((*path).to_owned(), entry);
        }
        self.record(&json!({ "managed": managed }));
    }

    /// The digest of a file of the repository.
    pub fn digest(&self, path: &str) -> String {
        sha256_hex(&fs::read(self.root.join(path)).unwrap())
    }

    pub fn record(&self, record: &Json) {
        self.write(".workflow-manager/installation.json", record.to_string());
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        let _ = fs::set_permissions(self.tmp(), fs::Permissions::from_mode(0o700));
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// The program that PATH finds.
pub fn real(program: &str) -> String {
    let output = Command::new("sh")
        .args(["-c", &format!("command -v {program}")])
        .output();
    String::from_utf8(output.unwrap().stdout)
        .unwrap()
        .trim()
        .to_owned()
}

/// Whether the process runs; a zombie does not.
pub fn runs(pid: &str) -> bool {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let state = stat
        .rsplit(") ")
        .next()
        .and_then(|rest| rest.chars().next());
    state.is_some_and(|state| !matches!(state, 'Z' | 'X'))
}
