//! Every command looks up its programs on `PATH` outside the repository that it works on.

#![cfg(unix)]

mod commands;
#[path = "../../workflow-core/tests/scene/mod.rs"]
mod scene;

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Output};

use commands::{files, shown, CONFIG, STATE};
use scene::{first, ordinary, Scene};

fn scene(tag: &str) -> Scene {
    Scene::new(tag, &files())
}

fn run(place: &Path, path: &OsStr, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_workflow"))
        .args(args)
        .current_dir(place)
        .env("PATH", path)
        .env("NO_COLOR", "1")
        .output()
        .unwrap()
}

/// One command for each group of places, and a text that shows that it got to its programs.
const COMMANDS: [(&[&str], &str); 8] = [
    // git
    (&["protocol", "next-action", "--work-item", "wi"], "\"ok\""),
    (&["state", "--acceptance-gate", "wi"], "\"ready\""),
    (&["fingerprint", "HEAD"], "UnknownWorkItemError"),
    // git, also for the repository itself
    (&["retention", "report"], "acme/widgets"),
    // git, mkdir and tar with its gzip
    (
        &["prepare-review", "HEAD", "implementation"],
        "Bundle ready",
    ),
    // python3, and the git that it starts
    (&["backlog", "generate"], "generated"),
    // the look for that python3
    (&["backlog", "preflight-accept", "wi"], "declared"),
    // the git of a script of the repository
    (
        &["bundle", "generate", "--stage", "implementation"],
        "after git",
    ),
];

#[test]
fn programs_are_looked_up_outside_the_repository() {
    let scene = scene("looked-up");
    for (args, text) in COMMANDS {
        for place in ["main", "linked"] {
            let place = scene.at(place);
            let expected = shown(&run(&place, &ordinary(), args));
            assert!(expected.contains(text), "{args:?}: {expected}");
            for entry in scene.entries() {
                let done = run(&place, &first(&entry, &ordinary()), args);
                // The folder of links is outside, so it stays for what a child starts itself.
                let is_the_childs = entry == scene.at("links") && args[1] == "generate";
                let started = if is_the_childs { "git\n" } else { "" };
                assert_eq!(scene.started(), started, "{args:?} with {entry:?}");
                assert_eq!(shown(&done), expected, "{args:?} with {entry:?}");
            }
        }
    }
}

/// Each program of the script by itself: the others come from the ordinary folders.
#[test]
fn a_folder_with_one_link_into_the_repository_is_not_the_scripts() {
    let scene = scene("one-link");
    let place = scene.at("main");
    let args = ["prepare-review", "HEAD", "implementation"];
    let expected = shown(&run(&place, &ordinary(), &args));
    for name in ["git", "tar", "gzip", "mkdir"] {
        let folder = scene.at(&format!("only-{name}"));
        std::fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(place.join(name), folder.join(name)).unwrap();
        // A link that leads nowhere takes no folder away.
        std::os::unix::fs::symlink(place.join("no-file"), folder.join("date")).unwrap();
        let done = run(&place, &first(folder.as_os_str(), &ordinary()), &args);
        assert_eq!(scene.started(), "", "{name}");
        assert_eq!(shown(&done), expected, "{name}");
    }
}

/// Git starts the filter of a file with the `PATH` that it got.
#[test]
fn the_filter_that_git_starts_gets_the_path_of_the_script() {
    let scene = scene("filter");
    let place = scene.at("main");
    let started = scene.at("started");
    let text = format!("#!/bin/sh\necho sed >> '{}'\ncat\n", started.display());
    scene::write_program(&place.join("sed"), &text);
    std::fs::write(place.join(".gitattributes"), "*.txt filter=lines\n").unwrap();
    std::fs::write(place.join("page.txt"), "one\n").unwrap();
    scene.git(&["add", "."]);
    scene.git(&["commit", "-q", "-m", "two"]);
    scene.git(&["config", "filter.lines.clean", "sed -e s/one/two/"]);
    std::fs::write(place.join("page.txt"), "one more\n").unwrap();
    let folder = scene.at("only-sed");
    std::fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(place.join("sed"), folder.join("sed")).unwrap();

    let path = first(folder.as_os_str(), &ordinary());
    let args = ["prepare-review", "HEAD", "implementation"];
    let done = shown(&run(&place, &path, &args));
    assert!(done.contains("Bundle ready"), "{done}");
    assert_eq!(scene.started(), "");
    let diff = std::fs::read_to_string(place.join(".ai-review/current/DIFF.patch"));
    // The `sed` of the host ran.
    assert!(diff.unwrap().contains("+two more"));
}

#[test]
fn a_program_only_in_the_repository_is_missing() {
    let scene = scene("missing");
    let place = scene.at("linked");
    for (args, _) in COMMANDS {
        let expected = shown(&run(&place, OsStr::new("/nonexistent"), args));
        for entry in scene.entries() {
            let done = run(&place, &entry, args);
            assert_eq!(scene.started(), "", "{args:?} with {entry:?}");
            assert_eq!(shown(&done), expected, "{args:?} with {entry:?}");
        }
    }
}

#[test]
fn a_generator_named_by_its_path_stays() {
    let scene = scene("named");
    let config = CONFIG.replace("\"python3\", \"tools/page.py\"", "\"./bin/python3\"");
    let file = scene.at("main/docs/ai-workflow/WORKFLOW_CONFIG.json");
    std::fs::write(file, config).unwrap();
    let done = run(&scene.at("main"), &ordinary(), &["backlog", "generate"]);
    assert_eq!(scene.started(), "python3\n", "{}", shown(&done));
}

/// The files below `folder`, by their names in it.
fn files_below(folder: &Path) -> Vec<(String, String)> {
    let mut files = Vec::new();
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else {
                let name = path.strip_prefix(folder).unwrap().to_str().unwrap();
                files.push((name.to_owned(), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    files
}

/// The commit `base` of the recorded case: the saved round names it.
const BASE_OF_THE_CASE: &str = "\
commit refs/tags/base
committer Parity <parity@example.invalid> 946684800 +0000
data 5
base
M 644 inline README.md
data 7
readme
M 644 inline docs/plan.md
data 41
# Plan (Revision 1)

Step one.
Step two.
";

/// The diff of two plans runs in a temporary folder.
#[test]
fn the_plan_diff_looks_outside_the_repository() {
    const CHANGES: &str = ".ai-review/wi/current.staging-t/CHANGES_SINCE_REVIEW.md";
    let case = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../parity/cases/g1-plan-changes-both-sections");
    let files = files_below(&case.join("input"));
    let files: Vec<_> = files
        .iter()
        .map(|(name, text)| (name.as_str(), text.as_str()))
        .collect();
    let scene = Scene::new("plan-diff", &files);
    for (name, _) in &files {
        // The saved round names the modes too.
        let plain = std::fs::Permissions::from_mode(0o644);
        std::fs::set_permissions(scene.at("main").join(name), plain).unwrap();
    }
    std::fs::write(scene.at("base"), BASE_OF_THE_CASE).unwrap();
    let import = Command::new("git")
        .args(["fast-import", "--quiet"])
        .current_dir(scene.at("main"))
        .stdin(std::fs::File::open(scene.at("base")).unwrap())
        .status();
    assert!(import.unwrap().success());
    let expected = std::fs::read_to_string(case.join("expected/files").join(CHANGES)).unwrap();
    let folder = |name: &str| format!(".ai-review/wi/{name}");
    let [current, pin, staging] = ["current", ".pin", ".pin.staging-t"].map(folder);
    let args = [
        "generator",
        "plan-changes",
        ".",
        "wi",
        CHANGES,
        &current,
        &pin,
        &staging,
    ];
    for entry in scene.entries() {
        let done = run(&scene.at("main"), &first(&entry, &ordinary()), &args);
        assert_eq!(scene.started(), "", "{entry:?}");
        assert!(done.status.success(), "{entry:?}: {}", shown(&done));
        let file = scene.at("main").join(CHANGES);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            expected,
            "{entry:?}"
        );
        std::fs::remove_file(file).unwrap();
    }
}

/// The generator of the backlog page, started by the step that completes a work item.
#[test]
fn the_generator_of_a_step_is_looked_up_outside_the_repository() {
    for number in 0..scene("step").entries().len() {
        // The step makes a commit, so each entry has a scene of its own.
        let scene = scene("step");
        let entry = scene.entries().swap_remove(number);
        scene.git(&["config", "user.name", "a"]);
        scene.git(&["config", "user.email", "a@b"]);
        let state = scene.at("main").join(STATE);
        let text = std::fs::read_to_string(&state).unwrap();
        std::fs::write(state, text.replace("PLANNING", "MILESTONE_COMPLETE")).unwrap();
        let args = ["accept", "finish", "--work-item", "wi", "--release", "v1"];
        let done = run(&scene.at("main"), &first(&entry, &ordinary()), &args);
        let is_links = entry == scene.at("links");
        let started = if is_links { "git\n" } else { "" };
        assert_eq!(scene.started(), started, "{entry:?}: {}", shown(&done));
        assert!(done.status.success(), "{entry:?}: {}", shown(&done));
        assert!(scene.git(&["show", "HEAD"]).contains("docs/ROADMAP.md"));
    }
}
