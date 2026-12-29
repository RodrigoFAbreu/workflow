//! Which programs the commands start that they look up on `PATH`, as whole processes. Every
//! `claude`, `codex` and other tool is a stand-in that notes its start and fails.

mod command_scene;
mod own_home;
mod program;
mod scratch_repo;

use std::ffi::OsString;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use command_scene::CommandScene;
use program::write_program;
use scratch_repo::{git, Folder};
use serde_json::{json, Value as Json};
use workflow_core::programs::{leads_into, trusted_path};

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

/// The place of the command is gone, so nothing can be looked up from it.
#[test]
fn a_deleted_working_folder_is_no_repository() {
    let scene = Scene::new();
    // The repository that the caller's variable names is not told either: nobody can say whether it is the target.
    let script = format!(
        "export GIT_DIR='{}'; /usr/bin/mkdir gone && cd gone && /usr/bin/rmdir ../gone && \"$@\" 2>&1; \
         echo \"exit $?\"",
        scene.at("main/.git").display()
    );
    for (args, place) in [
        (&["inspect", "."][..], "."),
        (&["explain", "."], "."),
        (&["run", ".."], ".."),
        (&["resume", "."], "."),
        (&["follow"], "."),
        (&["telemetry", "."], "."),
        (&["step", "../sub"], "../sub"),
    ] {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &script, "sh", PROGRAM]);
        command.arg("--runtime-dir").arg(scene.at("rt")).args(args);
        let (ran, said) = scene.run("main", &["main/tools", "host"], command);
        assert_eq!(ran, [""; 0], "{args:?}: {said}");
        let told = format!("{place} is not a Git repository: the working folder does not exist any more\nexit 20\n");
        assert!(said.ends_with(&told), "{args:?}: {said}");
    }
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
        "git is not used: it lies in the repository, or its PATH entry is not absolute)\nexit 20\n";
    let told = format!(
        "cannot tell whether {folder} is in a Git repository: git was not found on PATH outside that \
         folder ({folder}/"
    );
    let main_git = scene.at("main/.git").display().to_string();
    // The harness of an unknown model is looked up before the repository.
    let no_model = "with the harness.models setting\nexit 20\n";
    let commands: [(&[&str], &str); 3] = [
        (&["inspect", folder], usual),
        (&["step", folder], usual),
        (&["--model", "not-known", "step", folder], no_model),
    ];
    for (args, end) in commands {
        for entry in ["plain/tools", "plain/env", "plain/link"] {
            // The note about a variable of the caller asks no Git of the folder either.
            for variable in [String::new(), "GIT_DIR=".to_owned() + &main_git] {
                let script = "[ -z \"$0\" ] || export \"$0\"; \"$@\" 2>&1; echo \"exit $?\"";
                let mut command = Command::new("/bin/sh");
                command.args(["-c", script, &variable, PROGRAM]);
                command.arg("--runtime-dir").arg(scene.at("rt")).args(args);
                let (ran, said) = scene.run("home", &[entry], command);
                assert_eq!(ran, [""; 0], "{args:?} {entry}: {said}");
                assert!(said.ends_with(end), "{args:?} {entry}: {said}");
                assert_eq!(
                    said.contains(&told),
                    end == usual,
                    "{args:?} {entry}: {said}"
                );
            }
        }
    }
}

/// The same `plain`, with the Git of the host behind it: that one is asked, also for the note.
#[test]
fn the_note_about_a_variable_is_told_with_the_git_of_the_host() {
    let scene = Scene::new();
    std::fs::create_dir(scene.at("one")).unwrap();
    symlink(scene.at("plain/tools/git"), scene.at("one/git")).unwrap();
    let plain = scene.at("plain").display().to_string();
    for (variable, value) in [("GIT_DIR", "main/.git"), ("GIT_WORK_TREE", "main")] {
        let set = format!("{variable}={}", scene.at(value).display());
        let note = format!(
            "note: no Git repository at or above {plain}; {variable} of the environment is not used\n"
        );
        for first in ["plain/tools", "one"] {
            for place in [".", &plain] {
                let mut command = Command::new("/usr/bin/env");
                command.args([&set, PROGRAM, "--runtime-dir"]);
                command.arg(scene.at("rt")).args(["inspect", place]);
                let (ran, said) = scene.run("plain", &[first, "host"], command);
                assert_eq!(ran, [""; 0], "{variable} {first} {place}: {said}");
                assert!(said.ends_with(&note), "{variable} {first} {place}: {said}");
            }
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
            let told =
                "/codex is not used: it lies in the repository, or its PATH entry is not absolute)";
            assert!(
                args[0] != "verify-codex" || said.contains(told),
                "{folder} {entry}: {said}"
            );
        }
        let (ran, said) = scene.call("plain", &["plain/tools", "host"], args);
        let own = scene.at("plain/tools/codex");
        let is_named = said.contains(own.to_str().unwrap());
        assert!(!ran.is_empty() || is_named, "{args:?}: {said}");
        let (ran, said) = scene.call("plain", &["=tools", "host"], args);
        assert_eq!(ran, [""; 0], "{args:?}: {said}");
        assert!(!said.contains("/codex\n"), "{args:?}: {said}");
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

/// A script of the Workflow starts Git and `gh` by name, so its `PATH` finds those of the host.
#[test]
fn a_script_of_the_workflow_gets_the_path_of_the_host() {
    let scene = Scene::new();
    for tool in ["git", "gh"] {
        let own = format!("own-{tool}");
        std::fs::create_dir(scene.at(&own)).unwrap();
        std::fs::create_dir(scene.at(tool)).unwrap();
        symlink(scene.at("wt/tools").join(tool), scene.at(tool).join(tool)).unwrap();
    }
    symlink("/usr/bin/git", scene.at("own-git/git")).unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let mut pythons = std::env::split_paths(&path).map(|folder| folder.join("python3"));
    let python = pythons.find(|file| file.exists()).unwrap();
    symlink(python, scene.at("own-git/python3")).unwrap();
    scene.stand_in("own-gh/gh", 0);
    let script = "import os, shutil\n\
                  print([os.environ['PATH'], shutil.which('git'), shutil.which('gh')])\n";
    let own = ["own-git", "own-gh", "=/usr/bin"];
    let around =
        |before: &[&'static str], after: &[&'static str]| [before, &own[..], after].concat();
    // What the script gets, when it is not all of `path`.
    let some = |path: Vec<&'static str>| (path, own.to_vec());
    let all = |path: Vec<&'static str>| (path.clone(), path);
    let cases = [
        some(around(&["git"], &[])),
        some(around(&["gh"], &[])),
        some(around(&["git", "gh"], &[])),
        some(around(&[], &["git", "gh"])),
        some(around(&["main/tools"], &["wt/tools"])),
        some(around(&["=tools", "="], &["=."])),
        all(around(&[], &[])),
        all(around(
            &["missing", "with a space"],
            &["own-git", "own-git/", "=/usr/bin/../bin", "own-gh"],
        )),
    ];
    for root in ["main", "wt"] {
        for (path, kept) in &cases {
            let request = json!({
                "op": "contract.call",
                "args": ["run_in_private_copy", scene.at(root), {"tools/a.py": script}, "tools/a.py", []],
            });
            let file = scene.0.write("request", request.to_string());
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "exec \"$0\" < \"$1\""]);
            command.args([SHIM.as_ref(), file.as_os_str()]);
            let (_, said) = scene.run("plain", path, command);
            let kept = kept.iter().map(|name| match name.strip_prefix('=') {
                Some(absolute) => absolute.to_owned(),
                None => scene.at(name).display().to_string(),
            });
            let kept = kept.collect::<Vec<_>>().join(":");
            let [git, gh] = ["own-git/git", "own-gh/gh"].map(|name| scene.at(name));
            let expected = format!("['{kept}', '{}', '{}']", git.display(), gh.display());
            assert!(said.contains(&expected), "{root} {path:?}: {said}");
        }
    }
}

// ---- in a repository that a Manager and a Workflow manage ----

/// Folders of a [`CommandScene`] that lie in the repository, in a linked worktree of it, that hold links
/// into that worktree, and that are not absolute.
const IN_THE_CHECKOUTS: [&str; 4] = ["repo/.ai-review/tools", "wt/tools", "links", "=wt/tools"];
/// The one of them that stays on the `PATH` of the tool.
const KEPT: &str = "links";

/// A managed repository `repo` with the linked worktree `wt`. Each folder of [`IN_THE_CHECKOUTS`] has a
/// `tool` that notes its start, and so has `bin`, whose one then goes on with `answer`. `host` has what
/// the Controller needs besides, and nothing else.
fn managed(folder: &Folder, run: &Json, tool: &str, answer: &str) -> CommandScene {
    let scene = CommandScene::new(folder.path(), run);
    scene.shell(
        "git -C repo worktree add -q --detach ../wt
         mkdir -p repo/.ai-review/tools wt/tools links host
         for name in git python3 tr; do ln -s \"$(command -v $name)\" host/$name; done",
    );
    let ran = scene.path("ran");
    let ran = ran.display();
    for (place, then) in [
        ("repo/.ai-review/tools", "exit 1"),
        ("wt/tools", "exit 1"),
        ("bin", answer),
    ] {
        let text = format!("#!/bin/sh\necho \"$0 $PATH\" >> '{ran}'\n{then}\n");
        write_program(&scene.path(place).join(tool), &text);
    }
    symlink(
        scene.path("wt/tools").join(tool),
        scene.path("links").join(tool),
    )
    .unwrap();
    scene
}

/// `PATH` with these folders of the scene and `host`, and with nothing of this machine.
fn only(scene: &CommandScene, names: &[&str]) -> String {
    let names: Vec<&str> = names.iter().copied().chain(["host"]).collect();
    let path = scene.search(&names);
    let end = format!(":{}", std::env::var("PATH").unwrap());
    path.strip_suffix(&end).unwrap().to_owned()
}

/// The tool of `bin` ran, no other did, and it got these folders.
#[track_caller]
fn assert_only_that_of_bin_ran(scene: &CommandScene, tool: &str, done: &command_scene::Done) {
    let ran = scene.text("ran");
    let own = scene.path("bin").join(tool);
    let expected = format!("{} {}", own.display(), only(scene, &[KEPT, "bin"]));
    assert!(!ran.is_empty(), "{done:?}");
    assert!(ran.lines().all(|line| line == expected), "{ran}\n{done:?}");
}

#[test]
fn a_command_starts_the_manager_of_the_host() {
    let (folder, tool) = (Folder::new(), "workflow-manager");
    let scene = managed(&folder, &json!({}), tool, "exit 0");
    let done = scene.run_with(only(&scene, &IN_THE_CHECKOUTS), &["inspect", "repo"]);
    assert_eq!((done.code, scene.text("ran")), (Some(20), String::new()));
    let none = "no workflow-manager executable found";
    assert!(done.err.contains(none), "{done:?}");

    let path = only(&scene, &[&IN_THE_CHECKOUTS[..], &["bin"]].concat());
    let done = scene.run_with(path, &["inspect", "repo"]);
    assert_eq!(done.code, Some(0), "{done:?}");
    assert_only_that_of_bin_ran(&scene, tool, &done);
}

#[test]
fn a_command_starts_the_gh_of_the_host() {
    let url = "https://github.com/owner/name/pull/12";
    let run = json!({"claude": "exit 0\n", "binding": {"state": "PR_CLOSED_UNMERGED",
        "pr": {"number": 12, "url": url, "is_draft": false, "head_oid": "$head"}}});
    let closed = json!({
        "number": 12, "state": "CLOSED", "isDraft": false, "headRefName": "milestone/wi-1",
        "headRefOid": "0000000000000000000000000000000000000000", "baseRefName": "main",
        "isCrossRepository": false, "url": url, "mergedAt": null, "mergeCommit": null, "title": "t",
        "body": "b", "mergeStateStatus": "CLEAN"});
    let folder = Folder::new();
    let scene = managed(&folder, &run, "gh", &format!("echo '{closed}'"));
    let all = [&IN_THE_CHECKOUTS[..], &["bin"]].concat();

    scene.shell("mv bin/gh kept");
    let done = scene.run_with(only(&scene, &all), &["step", "repo"]);
    assert_eq!((done.code, scene.text("ran")), (Some(20), String::new()));
    assert!(done.err.contains("gh could not run"), "{done:?}");

    scene.shell("mv kept bin/gh");
    let done = scene.run_with(only(&scene, &all), &["step", "repo"]);
    // The answer was taken: the step stops at a closed pull request.
    assert_eq!(done.code, Some(10), "{done:?}");
    assert_only_that_of_bin_ran(&scene, "gh", &done);
}

#[test]
fn the_worker_gets_the_whole_path() {
    let folder = Folder::new();
    let run = json!({"claude": "printf '%s' \"$PATH\" > \"$here/path\"; turn; eof\n"});
    let scene = managed(&folder, &run, "other", "exit 1");
    let path = scene.search(&[&IN_THE_CHECKOUTS[..], &["bin"]].concat());
    let done = scene.run_with(&path, &["step", "repo"]);
    assert_eq!(done.code, Some(0), "{done:?}");
    assert_eq!(scene.text("work/path"), path);
}

/// The look-up of `workflow_core` that the Controller uses: a link that leads to itself is no folder
/// of the repository, and a name with a NUL cannot be compared, so it counts as inside.
#[test]
fn a_link_loop_stays_and_a_name_with_a_nul_counts_as_inside() {
    let scene = Scene::new();
    let repository = [scene.at("main")];
    symlink(scene.at("loop"), scene.at("loop")).unwrap();
    let path = [scene.at("loop"), scene.at("plain")].map(PathBuf::into_os_string);
    let path = path.join(":".as_ref());
    let kept = trusted_path(Some(&path), &repository);
    assert_eq!(kept.as_deref(), Some(path.as_os_str()));
    assert!(!leads_into(&scene.at("loop"), &repository));
    assert!(leads_into(Path::new("a\0b"), &repository));
}

/// The Workflow answers for the third time just before the worker starts.
#[test]
fn a_script_that_changes_or_goes_during_the_last_check_starts_no_worker() {
    for change in ["echo '# another' >>", "rm"] {
        let folder = Folder::new();
        let scene = CommandScene::new(folder.path(), &json!({ "claude": "touch started\n" }));
        let mut flow: Json = serde_json::from_str(&scene.text("flow.json")).unwrap();
        let answer = flow["next-action"][0].clone();
        let mut last = answer.clone();
        last["sh"] = json!(format!("{change} repo/scripts/workflow_protocol.py"));
        flow["next-action"] = json!([answer, answer, last]);
        std::fs::write(scene.path("flow.json"), flow.to_string()).unwrap();
        let done = scene.run(&["step", "repo"]);
        assert_eq!(done.code, Some(20), "{done:?}");
        let told = "are not the ones this operation is bound to (scripts/workflow_protocol.py); the step does \
                    not go on";
        assert!(done.err.contains(told), "{done:?}");
        let asked = scene.text("flow.log");
        assert_eq!(asked.matches("\"next-action\"").count(), 3, "{asked}");
        assert!(!scene.path("work/log").exists());
        let job = scene.job().unwrap();
        assert_eq!(job["status"], "FAILED", "{job}");
        assert_eq!(
            job["reconciliation_evidence"]["code"], "WorkerNotStarted",
            "{job}"
        );
        assert!(job["worker_process"].is_null(), "{job}");
    }
}

/// The same for a whole command, whatever the place of the folder on `PATH` is.
#[test]
fn a_step_gives_its_workflow_the_programs_of_the_host() {
    for tool in ["git", "gh"] {
        let folder = Folder::new();
        let answer = match tool {
            "git" => "exec /usr/bin/git \"$@\"",
            _ => "exit 0",
        };
        let run = json!({"claude": "turn; eof\n"});
        let scene = managed(&folder, &run, tool, answer);
        let mut flow: Json = serde_json::from_str(&scene.text("flow.json")).unwrap();
        let seen = scene.path("seen");
        let ask = format!(
            "{{ command -v {tool}; echo \"$PATH\"; }} >> '{}'",
            seen.display()
        );
        for answer in flow["next-action"].as_array_mut().unwrap() {
            answer["sh"] = json!(ask);
        }
        std::fs::write(scene.path("flow.json"), flow.to_string()).unwrap();
        let path = [&IN_THE_CHECKOUTS[..], &["bin"], &IN_THE_CHECKOUTS].concat();
        let done = scene.run_with(only(&scene, &path), &["step", "repo"]);
        assert_eq!(done.code, Some(0), "{done:?}");
        let own = scene.path("bin").join(tool);
        let expected = [own.display().to_string(), only(&scene, &["bin"])];
        let seen = scene.text("seen");
        let lines: Vec<&str> = seen.lines().collect();
        assert!(
            !lines.is_empty() && lines.chunks(2).all(|two| two == expected),
            "{tool}: {seen}"
        );
    }
}
