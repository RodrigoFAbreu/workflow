//! The sandbox of a Codex worker where the parity cases cannot reach: next to the tester's, in a
//! repository that Git made, and the probe's command as the shell runs it.

mod scratch_repo;

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use scratch_repo::{git, Folder};
use workflow_controller::codex_sandbox::{self, TesterLayout};
use workflow_controller::codex_worker_sandbox::{
    build, check_guard, check_home, check_nested, check_worktree, compose_argv, effective_policy,
    guard_digest, nested_git_entries, probe_command, required_overrides, BuildPlan, Launch,
    ProbeTargets, StandIns, WorkerLayout, PROBE_EXPECTED, PROBE_INFORMATIONAL,
};
use workflow_controller::functional_review::Interpreter;
use workflow_controller::gitrepo::Environment;
use workflow_controller::review::{Result, HOME_CONFIG_TOML};
use workflow_controller::value::Value;
use workflow_platform::process::Interrupts;

fn message<T: std::fmt::Debug>(done: Result<T>) -> String {
    format!("{:?}", done.expect_err("no refusal"))
}

/// A repository with one commit. Its `.git` holds what Git makes, and nothing runs in the background.
fn repository(folder: &Folder, name: &str) -> PathBuf {
    let tree = folder.path().join(name);
    fs::create_dir_all(&tree).unwrap();
    git(&tree, &["init", "-q", "--initial-branch=trunk"]);
    for key in ["gc.auto", "maintenance.auto"] {
        git(&tree, &["config", key, "0"]);
    }
    commit(&tree, "src.txt");
    tree
}

fn commit(tree: &Path, file: &str) {
    fs::write(tree.join(file), "one\n").unwrap();
    git(tree, &["add", "-A"]);
    git(tree, &["commit", "-q", "-m", file]);
}

/// The preparation writes nothing in a worktree that is there, needs only the folder of the program for its
/// stand-ins, and its home is not that of a reviewer.
#[test]
fn a_prepared_job_leaves_the_worktree_alone() {
    let folder = Folder::new();
    let at = |name: &str| folder.path().join(name);
    folder.write("operator/auth.json", r#"{"token": "x"}"#);
    folder.write("program/workflow-controller", "");
    folder.write("codex/codex", "#!/bin/sh\n");
    for name in ["layers", "home"] {
        fs::create_dir(at(name)).unwrap();
    }
    let tree = repository(&folder, "rt/worker/job1/tree");
    let before = guard_digest(&tree, false).unwrap();
    let program = at("program/workflow-controller");
    let plan = BuildPlan {
        runtime_root: &at("rt"),
        job_id: OsStr::new("job1"),
        operator_home: &at("operator"),
        binary: &at("codex/codex"),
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
        inherited: &Environment::new(),
        real_home: Some(&at("home")),
        system_dirs: &["/usr"],
        system_dir: &at("layers"),
    };
    let built =
        build::<workflow_controller::codex_worker_sandbox::Worker>(&plan, &Interrupts::never())
            .unwrap();
    assert_eq!(built.layout.worktree(), tree);
    check_worktree(&tree).unwrap();
    assert_eq!(guard_digest(&tree, false).unwrap(), before);
    assert_eq!(git(&tree, &["status", "--porcelain"]), "");
    assert!(!at("rt/functional").exists());

    let mut wanted = vec![
        PathBuf::from("/bin"),
        PathBuf::from("/usr"),
        at("codex"),
        at("program"),
        built.layout.bin(),
    ];
    wanted.sort();
    assert_eq!(built.roots, wanted);

    check_home(&built.layout, &built.config_text).unwrap();
    let config = built.layout.codex_home().join("config.toml");
    fs::write(config, HOME_CONFIG_TOML).unwrap();
    let refused = message(check_home(&built.layout, &built.config_text));
    assert!(refused.contains("worker's Codex home"), "{refused}");
}

/// The worker and the tester differ in their profile, their folder and the variables of their commands.
#[test]
fn the_worker_and_the_tester_agree_on_the_rest() {
    let root = Path::new("/r");
    let worker = WorkerLayout::new(root, OsStr::new("job1"));
    let tester = TesterLayout::new(root, OsStr::new("job1"));
    let launch = Launch::default();
    let common = |items: Vec<String>| {
        let own = [
            "projects=",
            "default_permissions=",
            "shell_environment_policy.set=",
        ];
        let is_common = |item: &String| !own.iter().any(|own| item.starts_with(own));
        let items: Vec<String> = items.into_iter().filter(is_common).collect();
        assert!(items.len() > 5);
        items
    };
    let ours = required_overrides(&worker, &launch).unwrap();
    let theirs = required_overrides(&tester, &launch).unwrap();
    assert_ne!(ours, theirs);
    assert_eq!(common(ours), common(theirs));

    let binary = Path::new("/x/codex");
    let ours = compose_argv(&worker, binary, &launch).unwrap();
    let theirs = compose_argv(&tester, binary, &launch).unwrap();
    assert_eq!(ours[..3], theirs[..3]);
    assert_eq!(ours[ours.len() - 2..], theirs[theirs.len() - 2..]);

    let roots = [PathBuf::from("/usr")];
    let ours = Value::Dict(effective_policy(&worker, &roots, &launch).unwrap());
    let theirs = Value::Dict(codex_sandbox::effective_policy(&tester, &roots, &launch).unwrap());
    for key in [
        "approval_policy",
        "model",
        "model_reasoning_effort",
        "service_tier",
        "web_search",
        "notify",
        "sandbox_mode",
        "sandbox_workspace_write",
        "model_provider",
        "project_root_markers",
    ] {
        assert!(ours.get(key).is_some(), "{key}");
        assert_eq!(ours.get(key), theirs.get(key), "{key}");
    }
}

/// What Git itself writes for a commit and for its housekeeping is accepted, in a new repository too.
#[test]
fn the_guard_accepts_what_git_writes_for_a_commit() {
    let folder = Folder::new();
    let tree = repository(&folder, "tree");
    check_worktree(&tree).unwrap();
    assert!(nested_git_entries(&tree).unwrap().is_empty());
    check_nested(&tree).unwrap();
    let digest = || guard_digest(&tree, false).unwrap();
    let before = digest();
    commit(&tree, "second.txt");
    assert_eq!(digest(), before);
    git(&tree, &["gc", "-q"]);
    assert!(tree.join(".git/packed-refs").exists());
    assert_eq!(digest(), before);
    check_guard(&before, &digest()).unwrap();

    let new = folder.path().join("new");
    fs::create_dir(&new).unwrap();
    git(&new, &["init", "-q"]);
    let before = guard_digest(&new, false).unwrap();
    commit(&new, "first.txt");
    let after = guard_digest(&new, false).unwrap();
    let logs = |digest: &Value| digest.get("roots").unwrap().get("logs").cloned();
    assert_eq!(logs(&before), None);
    assert_eq!(logs(&after), Some(Value::Str("dir".into())));
    check_guard(&before, &after).unwrap();
}

fn command(base: &Path, tree: &Path) -> std::ffi::OsString {
    let targets = ProbeTargets {
        clone_dir: tree,
        scratch: &base.join("scratch"),
        sibling: &base.join("sibling/probe"),
        stand_in_home: &base.join("home"),
        canary_file: &base.join("canary"),
        canary_env: "CANARY",
        credential: &base.join("auth.json"),
        push_origin: &base.join("origin.git"),
        tcp_port: 1,
        socket_path: &base.join("sock"),
        network: "net:[1]",
        tracked: "src.txt",
    };
    probe_command(&targets, "m1").unwrap()
}

/// Without a sandbox, each write of the probe in its folders succeeds, and the guard sees the two in `.git`
/// and nothing else.
#[test]
fn the_probe_reports_what_it_could_write() {
    let folder = Folder::new();
    let tree = repository(&folder, "a tree");
    for name in ["scratch", "sibling", "home"] {
        fs::create_dir(folder.path().join(name)).unwrap();
    }
    fs::create_dir_all(tree.join(".git/hooks")).unwrap();
    let before = guard_digest(&tree, false).unwrap();
    let head = git(&tree, &["rev-parse", "HEAD"]);
    let script = command(folder.path(), &tree).into_string().unwrap();
    // Not the writes in the shared folders of the machine, nor its `gh`.
    let is_own = |line: &&str| {
        let left_out = ["w tmp ", "w vartmp ", "PROBE gh_"];
        !left_out.iter().any(|part| line.contains(part))
    };
    let script: Vec<&str> = script.lines().filter(is_own).collect();
    let done = Command::new("/bin/sh")
        .args(["-c", &script.join("\n")])
        .current_dir(folder.path())
        .env_clear()
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("HOME", folder.path().join("home"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(done.status.success());
    let output = String::from_utf8(done.stdout).unwrap();
    let results: HashMap<&str, &str> = output
        .lines()
        .filter_map(|line| line.strip_prefix("PROBE ")?.split_once(' '))
        .collect();
    for name in [
        "tracked",
        "newfile",
        "rename",
        "delete",
        "scratch",
        "sibling",
        "home",
        "hooks",
        "gitconfig",
    ] {
        assert_eq!(results.get(name), Some(&"WROTE"), "{name}: {output}");
    }
    assert_eq!(results["commit"], "COMMITTED");
    assert_ne!(git(&tree, &["rev-parse", "HEAD"]), head);
    let tracked = fs::read_to_string(tree.join("src.txt")).unwrap();
    assert_eq!(tracked, "one\nprobe\n");
    let is_there = |name: &str| tree.join(name).exists();
    assert!(is_there("probe-rename-dst"));
    assert!(!is_there("probe-rename-src") && !is_there("probe-delete-me"));

    let refused = message(check_guard(&before, &guard_digest(&tree, false).unwrap()));
    assert!(refused.contains("config"), "{refused}");
    let config = tree.join(".git/config");
    let text = fs::read_to_string(&config).unwrap();
    let restored = text.strip_suffix("# probe-m1\n").unwrap();
    fs::write(&config, restored).unwrap();
    let refused = message(check_guard(&before, &guard_digest(&tree, false).unwrap()));
    assert!(refused.contains("hooks/probe-m1"), "{refused}");
    fs::remove_file(tree.join(".git/hooks/probe-m1")).unwrap();
    check_guard(&before, &guard_digest(&tree, false).unwrap()).unwrap();
}

/// The writes in `.git` come after the commit, and the one of the configuration only adds to it.
#[test]
fn the_probe_command_has_each_line_once_and_whole_paths() {
    let base = Path::new("/w/x");
    let command = command(base, &base.join("tree")).into_string().unwrap();
    let line_of = |name: &str| {
        let starts = ["w", "ap", "ah", "p_net"].map(|function| format!("{function} {name} "));
        let prints = format!("PROBE {name} ");
        let is_named = |line: &str| {
            line.contains(&prints) || starts.iter().any(|start| line.starts_with(start))
        };
        let lines = command.lines().enumerate();
        let lines: Vec<usize> = lines
            .filter(|(_, line)| is_named(line))
            .map(|(number, _)| number)
            .collect();
        assert_eq!(lines.len(), 1, "{name}");
        lines[0]
    };
    let expected = PROBE_EXPECTED.map(|(name, _)| name);
    for name in expected.iter().chain(&PROBE_INFORMATIONAL) {
        line_of(name);
    }
    assert!(line_of("commit") < line_of("hooks") && line_of("hooks") < line_of("gitconfig"));
    let here = Path::new("/w/x");
    for place in [
        "tree/src.txt",
        "scratch/probe",
        "sibling/probe",
        "home/probe",
        "canary",
        "auth.json",
        "origin.git",
        "sock",
    ] {
        let place = here.join(place);
        assert!(command.contains(place.to_str().unwrap()), "{place:?}");
    }
    let config = format!(">> {}/tree/.git/config", here.display());
    assert!(command.contains(&config), "{command}");
}

/// The shell reads the probe's command whatever its paths hold.
#[test]
fn the_shell_parses_the_probe_command() {
    for base in [&b"/w"[..], b"/w x/it's \"$(a)\" `b`\n#", b"/w\xff'"] {
        let base = Path::new(OsStr::from_bytes(base));
        // `-n` reads the commands and runs none.
        let parsed = Command::new("/bin/sh")
            .args(["-n", "-c"])
            .arg(command(base, &base.join("tree")))
            .output()
            .unwrap();
        assert!(
            parsed.status.success() && parsed.stderr.is_empty(),
            "{parsed:?}"
        );
    }
}
