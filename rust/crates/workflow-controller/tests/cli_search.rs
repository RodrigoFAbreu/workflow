//! Which programs the commands start that they look up on `PATH`, as whole processes. Every
//! `claude`, `codex` and other tool is a stand-in that notes its start and fails.

mod program;
mod scratch_repo;

use std::ffi::OsString;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use program::write_program;
use scratch_repo::{git, Folder};

const PROGRAM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-cli");
const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");
const TOOLS: [&str; 8] = [
    "bwrap",
    "claude",
    "codex",
    "gh",
    "git",
    "python3",
    "socat",
    "workflow-manager",
];
/// What the check of the host says when it finds no `python3`.
const NO_PYTHON: &str =
    "the seccomp filter check cannot be run: PATH has no python3 that can be used";

/// `main` and its linked worktree `wt`, each with `tools`, a folder `plain` that is in no repository,
/// `links` with links to the tools of `wt`, and the `host` with programs that work.
struct Scene(Folder);

impl Scene {
    fn new() -> Scene {
        let scene = Scene(Folder::new());
        for name in [
            "main/sub", "host", "links", "home", "claude", "codex", "plain",
        ] {
            std::fs::create_dir_all(scene.at(name)).unwrap();
        }
        scene.0.write("main/file", "text\n");
        // Made up, so that a refresh of the usage gets as far as its programs.
        for name in ["claude/.credentials.json", "codex/auth.json"] {
            use std::os::unix::fs::PermissionsExt;
            let file = scene.0.write(name, "{\"made\": \"up\"}\n");
            std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let main = scene.at("main");
        git(&main, &["init", "-q", "--initial-branch=main"]);
        git(&main, &["add", "file"]);
        git(&main, &["commit", "-q", "-m", "init"]);
        git(&main, &["worktree", "add", "-q", "../wt"]);
        for folder in ["main/tools", "wt/tools", "plain/tools"] {
            for tool in TOOLS {
                scene.stand_in(&format!("{folder}/{tool}"), 1);
            }
        }
        for tool in TOOLS {
            symlink(
                scene.at("wt/tools").join(tool),
                scene.at("links").join(tool),
            )
            .unwrap();
        }
        for tool in ["bwrap", "socat"] {
            scene.stand_in(&format!("host/{tool}"), 0);
        }
        symlink("/usr/bin/git", scene.at("host/git")).unwrap();
        std::fs::copy("/usr/bin/false", scene.at("build")).unwrap();
        scene
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }

    fn stand_in(&self, name: &str, exit: i32) {
        std::fs::create_dir_all(self.at(name).parent().unwrap()).unwrap();
        let ran = self.at("ran");
        let text = format!(
            "#!/bin/sh\necho \"$0\" >> '{}'\nexit {exit}\n",
            ran.display()
        );
        write_program(&self.at(name), &text);
    }

    /// What started, but the tools of `host`, and what was said. A `=` starts a relative entry.
    fn run(&self, folder: &str, path: &[&str], mut command: Command) -> (Vec<String>, String) {
        let path = path.iter().map(|name| match name.strip_prefix('=') {
            Some(relative) => OsString::from(relative),
            None => self.at(name).into(),
        });
        let path: Vec<OsString> = path.collect();
        let done = command
            .current_dir(self.at(folder))
            .env_clear()
            .env("HOME", self.at("home"))
            .env("CLAUDE_CONFIG_DIR", self.at("claude"))
            .env("CODEX_HOME", self.at("codex"))
            .env("PATH", path.join(":".as_ref()))
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let ran = std::fs::read_to_string(self.at("ran")).unwrap_or_default();
        let _ = std::fs::remove_file(self.at("ran"));
        let root = format!("{}/", self.0.path().display());
        let ran = ran.lines().map(|line| line.replace(&root, ""));
        let ran = ran.filter(|line| !line.starts_with("host/")).collect();
        let said = [done.stdout, done.stderr].concat();
        (ran, String::from_utf8_lossy(&said).into_owned())
    }

    fn call(&self, folder: &str, path: &[&str], args: &[&str]) -> (Vec<String>, String) {
        let mut command = Command::new(PROGRAM);
        command.args(["--runtime-dir".as_ref(), self.at("rt").as_os_str()]);
        self.run(folder, path, {
            command.args(args);
            command
        })
    }

    /// `verify-claude` of a build that answers nothing.
    fn verify(&self, folder: &str, path: &[&str]) -> (Vec<String>, String) {
        let build = self.at("build");
        let binary = build.to_str().unwrap();
        self.call(
            folder,
            path,
            &["--claude-binary", binary, "verify-claude", "--force"],
        )
    }
}

/// A place of the repository and an entry of `PATH` that leads into another checkout, or into it.
const INSIDE: [(&str, &str); 8] = [
    ("main", "main/tools"),
    ("main", "wt/tools"),
    ("wt", "main/tools"),
    ("wt", "wt/tools"),
    ("main/sub", "main/tools"),
    ("main", "links"),
    ("main", "=tools"),
    ("main/sub", "=../tools"),
];

#[test]
fn a_command_on_a_repository_starts_none_of_its_programs() {
    let scene = Scene::new();
    let named = |folder: &str| scene.at(folder).to_str().unwrap().to_owned();
    for (folder, entry) in INSIDE {
        let repo = named(folder);
        let (ran, said) = scene.call(folder, &[entry, "host"], &["inspect", &repo]);
        assert_eq!(ran, [""; 0], "{folder} {entry}: {said}");
    }
    let (ran, said) = scene.call(
        "main",
        &["plain/tools", "host"],
        &["inspect", &named("main")],
    );
    assert_eq!(ran.first().unwrap(), "plain/tools/git", "{said}");
}

/// `plain` is no repository and holds the only `git`: as a file, and through links to programs of the
/// host.
#[test]
fn a_git_of_the_folder_itself_is_not_asked() {
    let scene = Scene::new();
    let folder = scene.at("plain");
    let folder = folder.to_str().unwrap();
    scene.stand_in("plain/env/rev-parse", 0);
    symlink("/usr/bin/env", scene.at("plain/env/git")).unwrap();
    std::fs::create_dir(scene.at("plain/link")).unwrap();
    symlink("/usr/bin/git", scene.at("plain/link/git")).unwrap();
    let usual =
        "is not a Git repository (or none of its parents is): fatal: not a git repository (or any \
                 of the parent directories): .git\nexit 20\n";
    // The harness of an unknown model is looked up before the repository.
    let no_model = "with the harness.models setting\nexit 20\n";
    let commands: [(&[&str], &str); 3] = [
        (&["inspect", folder], usual),
        (&["step", folder], usual),
        (&["--model", "not-known", "step", folder], no_model),
    ];
    for (args, end) in commands {
        for entry in ["plain/tools", "plain/env", "plain/link"] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "\"$@\" 2>&1; echo \"exit $?\"", "sh", PROGRAM]);
            command.arg("--runtime-dir").arg(scene.at("rt")).args(args);
            let (ran, said) = scene.run("home", &[entry], command);
            assert_eq!(ran, [""; 0], "{args:?} {entry}: {said}");
            assert!(said.ends_with(end), "{args:?} {entry}: {said}");
        }
    }
}

#[test]
fn an_empty_git_folder_below_does_not_hide_the_repository() {
    let scene = Scene::new();
    std::fs::create_dir(scene.at("main/sub/.git")).unwrap();
    let repo = scene.at("main/sub");
    let args = ["inspect", repo.to_str().unwrap()];
    let (ran, said) = scene.call("main/sub", &["main/tools", "host"], &args);
    assert_eq!(ran, [""; 0], "{said}");
}

#[test]
fn a_command_without_a_repository_leaves_out_the_one_it_runs_in() {
    let scene = Scene::new();
    // `verify-codex` names the program that it found and does not start this one.
    let commands: [&[&str]; 2] = [&["usage", "--refresh"], &["verify-codex", "--force"]];
    for args in commands {
        for (folder, entry) in INSIDE {
            let (ran, said) = scene.call(folder, &[entry, "host"], args);
            assert_eq!(ran, [""; 0], "{args:?} {folder} {entry}: {said}");
            assert!(
                !said.contains("/codex\n"),
                "{args:?} {folder} {entry}: {said}"
            );
        }
        let (ran, said) = scene.call("plain", &["plain/tools", "host"], args);
        let own = scene.at("plain/tools/codex");
        let is_named = said.contains(own.to_str().unwrap());
        assert!(!ran.is_empty() || is_named, "{args:?}: {said}");
    }
}

#[test]
fn the_check_of_the_host_takes_no_python_of_the_repository() {
    let scene = Scene::new();
    for (folder, entry) in INSIDE {
        let (ran, said) = scene.verify(folder, &[entry, "host"]);
        assert_eq!(ran, [""; 0], "{folder} {entry}: {said}");
        assert!(said.contains(NO_PYTHON), "{folder} {entry}: {said}");
        let (ran, said) = scene.verify(folder, &[entry, "plain/tools"]);
        assert_eq!(ran, ["plain/tools/bwrap"], "{folder} {entry}: {said}");
    }
}

#[test]
fn the_check_of_the_host_leaves_nothing_out_where_there_is_no_repository() {
    let scene = Scene::new();
    let (ran, said) = scene.verify("plain", &["host", "plain/tools"]);
    assert_eq!(ran, ["plain/tools/python3"], "{said}");
    let (ran, said) = scene.verify("plain", &["host", "=tools"]);
    assert!(ran.is_empty() && said.contains(NO_PYTHON), "{said}");
}

#[test]
fn a_script_of_the_target_runs_with_no_python_of_its_worktrees() {
    let scene = Scene::new();
    let ask = |root: &str, path: &[&str]| {
        let request = serde_json::json!({
            "op": "contract.call",
            "args": ["run_in_private_copy", scene.at(root), {"tools/a.py": ""}, "tools/a.py", []],
        });
        let file = scene.0.write("request", request.to_string());
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "exec \"$0\" < \"$1\""]);
        command.args([SHIM.as_ref(), file.as_os_str()]);
        scene.run("plain", path, command)
    };
    for (root, entry) in [
        ("main", "main/tools"),
        ("main", "wt/tools"),
        ("wt", "main/tools"),
        ("main", "links"),
    ] {
        let (ran, said) = ask(root, &[entry, "host"]);
        // The shim knows no target, so another `git` may start; the interpreter is found by its root.
        assert!(
            !ran.iter().any(|one| one.ends_with("/python3")),
            "{root} {entry}: {ran:?}"
        );
        assert!(
            said.contains("has no python3 outside the target"),
            "{root} {entry}: {said}"
        );
    }
    let (ran, said) = ask("main", &["host", "plain/tools"]);
    assert_eq!(ran, ["plain/tools/python3"], "{said}");
}
