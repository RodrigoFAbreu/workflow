//! Which `GIT_*` variables the programs get that the Workflow starts. One test only: it changes the
//! environment of this process.

#![cfg(unix)]

mod scene;

use std::path::Path;

use scene::{first, ordinary, write_program, Scene};
use serde_json::json;
use workflow_core::backlog_commands::run_host_generator;
use workflow_core::forge::{DefaultRun, GhRunner};
use workflow_core::git::{CwdRepr, GitCommand, GitRunner, SystemGit, Timeout};
use workflow_core::git_environment::dropped;
use workflow_core::git_transitions_5c::materialize_pinned_worktree_at_commit;
use workflow_core::programs::host_command;
use workflow_core::pyfmt::os::rmtree_ignore_errors;
use workflow_core::temp::SystemTempRoot;

const KEPT: [(&str, &str); 10] = [
    ("GIT_AUTHOR_NAME", "a"),
    ("GIT_CEILING_DIRECTORIES", "/nonexistent"),
    ("GIT_CONFIG_COUNT", "1"),
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_KEY_0", "a.b"),
    ("GIT_CONFIG_PARAMETERS", "'a.c'='d'"),
    ("GIT_CONFIG_VALUE_0", "c"),
    ("GIT_NO_REPLACE_OBJECTS", "1"),
    ("GIT_OPTIONAL_LOCKS", "0"),
    ("GIT_SSH_COMMAND", "ssh"),
];
const DROPPED: [&str; 11] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_ANYTHING_NEW",
    "GIT_COMMON_DIR",
    "GIT_CONFIG",
    "GIT_DIFF_OPTS",
    "GIT_DIR",
    "GIT_EXEC_PATH",
    "GIT_EXTERNAL_DIFF",
    "GIT_LITERAL_PATHSPECS",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
];

#[test]
fn every_program_gets_the_variables_that_stay() {
    let scene = Scene::new("variables", &[]);
    let (main, tools) = (scene.at("main"), scene.at("tools"));
    for name in ["git", "gh"] {
        write_program(&tools.join(name), "#!/bin/sh\nenv | grep ^GIT_ | sort\n");
    }
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            std::env::remove_var(name);
        }
    }
    for (name, value) in KEPT {
        std::env::set_var(name, value);
    }
    for name in DROPPED {
        std::env::set_var(name, "x");
    }
    let usual = ordinary();
    std::env::set_var("PATH", first(tools.as_os_str(), &usual));

    let kept = KEPT
        .map(|(name, value)| format!("{name}={value}\n"))
        .concat();
    let call = |set: &[(&str, &str)]| GitCommand {
        args: Vec::new(),
        cwd: Some(main.clone()),
        cwd_repr: CwdRepr::Path,
        env_remove: Vec::new(),
        env_set: set
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
        stdin: None,
        timeout: Some(Timeout::Int(60)),
    };
    let text = |bytes: Vec<u8>| String::from_utf8(bytes).unwrap();
    let git = SystemGit::default();
    assert_eq!(text(git.run(&call(&[])).unwrap().stdout), kept, "git");
    let generator = run_host_generator("git", &call(&[])).unwrap();
    assert_eq!(text(generator.stdout), kept, "the generator");
    let host = host_command("git", Some(Path::new(&main)))
        .output()
        .unwrap();
    assert_eq!(text(host.stdout), kept, "a program of the host");
    let gh = [json!(tools.join("gh"))];
    assert_eq!(
        DefaultRun.run_for(&main, &gh, Timeout::Int(60)).unwrap(),
        kept,
        "gh"
    );

    // What the call itself sets stays.
    let set = text(git.run(&call(&[("GIT_DIR", "y")])).unwrap().stdout);
    assert!(set.contains("GIT_DIR=y\n"), "{set}");
    // A program with the environment that the call gives it.
    let given = SystemGit::with_program(tools.join("git"));
    let given = text(given.run(&call(&[])).unwrap().stdout);
    assert_eq!(given.lines().count(), KEPT.len() + DROPPED.len(), "{given}");

    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            std::env::remove_var(name);
        }
    }
    std::env::set_var("PATH", usual);
    which_index_of_the_caller_stays(&scene);
    a_temporary_checkout_has_an_index_of_its_own(&scene);
}

fn which_index_of_the_caller_stays(scene: &Scene) {
    let (main, linked) = (scene.at("main"), scene.at("linked"));
    let deep = main.join("deep");
    std::fs::create_dir(&deep).unwrap();
    let init = ["init", "-q", "../other"];
    scene.git(&init);
    let main_index = main.join(".git/index");
    let own = main.join(".git/worktrees/linked/index");
    assert!(own.exists());
    for (place, index, stays) in [
        (&main, main_index.clone(), true),
        (&main, ".git/index".into(), true),
        (&deep, ".git/index".into(), true),
        (&main, main.join(".git/next-index-1.lock"), true),
        (&main, scene.at("index"), true),
        (&linked, own.clone(), true),
        (&linked, main_index, false),
        (&linked, ".git/index".into(), false),
        (&main, own, false),
        (&main, scene.at("other/.git/index"), false),
        (&deep, "../other/.git/index".into(), false),
    ] {
        std::env::set_var("GIT_INDEX_FILE", &index);
        let is_dropped = dropped(place).contains(&"GIT_INDEX_FILE".into());
        assert_eq!(!is_dropped, stays, "{place:?} {index:?}");
    }
    std::env::remove_var("GIT_INDEX_FILE");
}

/// The caller's index is one for the repository, wherever it lies. The checkout does not get it.
fn a_temporary_checkout_has_an_index_of_its_own(scene: &Scene) {
    let (main, index) = (scene.at("main"), scene.at("index"));
    let head = scene.git(&["rev-parse", "HEAD"]);
    std::fs::copy(main.join(".git/index"), &index).unwrap();
    let before = std::fs::read(&index).unwrap();
    std::env::set_var("GIT_INDEX_FILE", &index);
    let git = SystemGit::default();
    let copy = materialize_pinned_worktree_at_commit(&git, &SystemTempRoot, &main, &head).unwrap();
    std::env::remove_var("GIT_INDEX_FILE");
    let has_own = copy.join(".git/index").exists();
    rmtree_ignore_errors(&copy);
    assert!(has_own, "the checkout took the index of the caller");
    assert_eq!(std::fs::read(&index).unwrap(), before);
}
