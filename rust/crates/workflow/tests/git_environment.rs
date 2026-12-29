//! Which repository, index and programs the commands use when the caller sets `GIT_*` variables.

#![cfg(unix)]

mod commands;
#[path = "../../workflow-core/tests/scene/mod.rs"]
mod scene;

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output};

use commands::{files, shown, STATE};
use scene::{write_program, Scene};

type Variables<'a> = &'a [(&'a str, OsString)];

const ACCEPT: [&str; 6] = ["accept", "finish", "--work-item", "wi", "--release", "v1"];
const BUNDLE: [&str; 4] = ["bundle", "generate", "--stage", "implementation"];

/// A repository with the work item `item`.
fn scene(tag: &str, item: &str) -> Scene {
    let texts = files().into_iter().map(|(name, text)| {
        let text = text.replace("id: wi", &format!("id: {item}"));
        let text = text.replace("\"wi\"", &format!("\"{item}\""));
        (name, text)
    });
    let texts: Vec<_> = texts.collect();
    let texts: Vec<_> = texts
        .iter()
        .map(|(name, text)| (*name, text.as_str()))
        .collect();
    let scene = Scene::new(tag, &texts);
    scene.git(&["config", "user.name", "a"]);
    scene.git(&["config", "user.email", "a@b"]);
    scene.git(&[
        "remote",
        "set-url",
        "origin",
        &format!("https://github.com/acme/{item}.git"),
    ]);
    scene
}

/// Makes [`ACCEPT`] possible in `checkout`.
fn complete(checkout: &Path) {
    let file = checkout.join(STATE);
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(file, text.replace("PLANNING", "MILESTONE_COMPLETE")).unwrap();
}

fn run(place: &Path, args: &[&str], variables: Variables) -> Output {
    Command::new(env!("CARGO_BIN_EXE_workflow"))
        .args(args)
        .current_dir(place)
        .env("NO_COLOR", "1")
        .envs(variables.iter().map(|(name, value)| (name, value)))
        .output()
        .unwrap()
}

/// A `pre-commit` hook that runs `text` once, not for a commit that it makes itself.
fn hook(folder: &Path, text: &str) {
    let text = format!("#!/bin/sh\n[ -z \"$IN_HOOK\" ] || exit 0\nexport IN_HOOK=1\n{text}\n");
    write_program(&folder.join("hooks/pre-commit"), &text);
}

/// The two ways to commit: Git gives a hook a different index for each.
const WAYS: [&str; 2] = ["--quiet", "--all"];

fn commit(place: &Path, way: &str) {
    for args in [&["add", "-u"][..], &["commit", "-m", "two", way]] {
        let done = Command::new("git")
            .args(["-c", "user.name=a", "-c", "user.email=a@b"])
            .args(args)
            .current_dir(place)
            .output()
            .unwrap();
        assert!(done.status.success(), "{}", shown(&done));
    }
}

#[test]
fn the_current_folder_decides_the_repository() {
    let commands: [(&[&str], &str); 7] = [
        (&["state", "--acceptance-gate", "wi"], "\"ready\""),
        (&["retention", "report"], "acme/wi"),
        (&BUNDLE, "after git"),
        (
            &["prepare-review", "HEAD", "implementation"],
            "Bundle ready",
        ),
        (&["backlog", "generate"], "generated"),
        (&["backlog", "check"], "\"fresh\": true"),
        (&ACCEPT, "\"ok\""),
    ];
    for names in [
        &["GIT_DIR"][..],
        &["GIT_WORK_TREE"],
        &["GIT_DIR", "GIT_WORK_TREE"],
    ] {
        let [here, other] =
            [("here", "wi"), ("other", "other")].map(|(tag, item)| scene(tag, item));
        complete(&here.at("main"));
        let state = |scene: &Scene| {
            let status = scene.git(&["status", "--porcelain", "--ignored"]);
            (scene.git(&["rev-parse", "HEAD"]), status)
        };
        let (head, before) = (state(&here).0, state(&other));
        let value = |name: &str| match name {
            "GIT_DIR" => other.at("main/.git"),
            _ => other.at("main"),
        };
        let variables: Vec<_> = names
            .iter()
            .map(|name| (*name, value(name).into()))
            .collect();
        for (args, text) in commands {
            let done = shown(&run(&here.at("main"), args, &variables));
            assert!(done.contains(text), "{args:?} with {names:?}: {done}");
            assert_eq!(state(&other), before, "{args:?} with {names:?}");
        }
        assert_eq!(here.git(&["rev-parse", "HEAD^"]), head);
        let changed = here.git(&["show", "--format=", "--name-only", "HEAD"]);
        assert!(changed.contains(STATE), "{names:?}: {changed}");
    }
}

/// The review-bundle script says which files are staged in the index that it uses.
#[test]
fn an_index_of_another_checkout_is_not_used() {
    let scene = scene("index", "wi");
    let [main, linked, sub] = ["main", "linked", "main/sub"].map(|name| scene.at(name));
    let seen = scene.at("seen");
    let script = format!(
        "#!/bin/sh\n{{ git diff --cached --name-only; echo \"exit $?\"; }} > '{}'\nexit 3\n",
        seen.display()
    );
    write_program(&main.join("scripts/prepare-ai-review.sh"), &script);
    scene.git(&["commit", "-q", "-a", "-m", "script"]);
    scene.git(&["-C", "../linked", "checkout", "-q", "main~0"]);
    let git_folder = main.join(".git/modules/sub");
    std::fs::create_dir(main.join(".git/modules")).unwrap();
    scene.git(&[
        "init",
        "-q",
        "--separate-git-dir",
        git_folder.to_str().unwrap(),
        "sub",
    ]);
    let staged = || {
        let text = std::fs::read_to_string(&seen).unwrap();
        std::fs::remove_file(&seen).unwrap();
        let names = text.strip_suffix("exit 0\n");
        names.expect("Git reads an index").trim().to_owned()
    };

    // The hook of a commit in one checkout runs the command in the same or in another one.
    let file = "docs/backlog.yaml";
    write_program(&sub.join(file), "one");
    scene.git(&["-C", "sub", "add", "."]);
    for (from, git_folder, to, expected) in [
        (&main, ".git", &main, file),
        (&linked, ".git", &linked, file),
        (&linked, ".git", &main, ""),
        (&main, ".git", &linked, ""),
        (&sub, ".git/modules/sub", &main, ""),
    ] {
        let workflow = env!("CARGO_BIN_EXE_workflow");
        let text = format!(
            "cd '{}' && '{workflow}' {} >&2 || :",
            to.display(),
            BUNDLE.join(" ")
        );
        hook(&main.join(git_folder), &text);
        for way in WAYS {
            write_program(&from.join(file), &format!("{from:?} {to:?} {way}"));
            commit(from, way);
            assert_eq!(staged(), expected, "{from:?} to {to:?}, {way}");
        }
    }

    // An index in no Git folder is what the caller says. A relative name starts at the top.
    let copy = scene.at("copy");
    std::fs::copy(main.join(".git/index"), &copy).unwrap();
    let add = ["update-index", "--force-remove", file];
    let done = Command::new("git")
        .args(add)
        .env("GIT_INDEX_FILE", &copy)
        .current_dir(&main)
        .status();
    assert!(done.unwrap().success());
    let others = scene.at("linked/.git-index");
    std::os::unix::fs::symlink(main.join(".git/worktrees/linked/index"), &others).unwrap();
    for (index, expected) in [
        (copy.as_os_str(), file),
        ("../copy".as_ref(), file),
        ("../linked/.git-index".as_ref(), ""),
        (".git/index".as_ref(), ""),
    ] {
        run(
            &main.join("docs"),
            &BUNDLE,
            &[("GIT_INDEX_FILE", index.to_owned())],
        );
        assert_eq!(staged(), expected, "{index:?}");
    }
}

/// `accept finish` in the hook of a commit in another worktree commits the files of its own.
#[test]
fn a_commit_from_the_hook_of_another_worktree_has_its_own_files() {
    let ways = WAYS.map(|way| [("linked", "main", way), ("main", "linked", way)]);
    for (from, to, way) in ways.into_iter().flatten() {
        let scene = scene("hook", "wi");
        let workflow = env!("CARGO_BIN_EXE_workflow");
        let finish = ACCEPT.join(" ");
        let text = format!(
            "cd '{}' && '{workflow}' {finish} >&2",
            scene.at(to).display()
        );
        hook(&scene.at("main/.git"), &text);
        write_program(&scene.at(from).join("bin/gh"), "from the other worktree");
        let checkout = scene.at(to);
        complete(&checkout);
        commit(&scene.at(from), way);
        let changed = scene.git(&[
            "-C",
            checkout.to_str().unwrap(),
            "show",
            "--format=",
            "--name-only",
        ]);
        assert!(changed.contains(STATE), "{from} to {to}, {way}: {changed}");
        assert!(
            !changed.contains("bin/gh"),
            "{from} to {to}, {way}: {changed}"
        );
    }
}

/// Git puts its folder of programs first on the `PATH` of a hook.
#[test]
fn a_hook_finds_the_programs_of_the_host() {
    let scene = scene("exec-path", "wi");
    let ran = scene.at("ran");
    complete(&scene.at("main"));
    hook(
        &scene.at("main/.git"),
        &format!("git --version > '{}'", ran.display()),
    );
    let variables = [("GIT_EXEC_PATH", scene.at("main/bin").into())];
    let done = run(&scene.at("main"), &ACCEPT, &variables);
    assert_eq!(scene.started(), "", "{}", shown(&done));
    assert!(done.status.success(), "{}", shown(&done));
    assert!(std::fs::read_to_string(ran)
        .unwrap()
        .starts_with("git version"));
}

#[test]
fn a_repository_that_only_a_variable_names_is_not_found_and_the_error_says_so() {
    let scene = scene("named", "wi");
    let outside = scene.at("outside");
    std::fs::create_dir(&outside).unwrap();
    let variables = [("GIT_DIR", scene.at("main/.git").into())];
    for args in [&["fingerprint", "HEAD"][..], &ACCEPT, &["backlog", "check"]] {
        let plain = shown(&run(&outside, args, &[]));
        let line = format!(
            "note: no Git repository at or above {}; GIT_DIR of the environment is not used",
            outside.display()
        );
        let named = shown(&run(&outside, args, &variables));
        assert_eq!(
            named.trim_end(),
            format!("{}\n{line}", plain.trim_end()),
            "{args:?}"
        );
    }
    // The script says it before its own error.
    let review = ["prepare-review", "HEAD", "implementation"];
    let done = run(&outside, &review, &variables);
    let line = format!(
        "note: no Git repository at or above {}; GIT_DIR of the environment is not used\n\
         error: not inside a git repository\n",
        outside.display()
    );
    assert_eq!(String::from_utf8(done.stderr).unwrap(), line);
    assert_eq!(done.status.code(), Some(1));
    // Git fails in a repository.
    let args = ["prepare-review", "nosuch", "implementation"];
    let done = shown(&run(&scene.at("main"), &args, &variables));
    assert!(done.contains("does not resolve"), "{done}");
    assert!(!done.contains("note: "), "{done}");
}
