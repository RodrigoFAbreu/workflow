//! What the seams of the Workflow start with a `PATH` that leads into the repository. One test only:
//! it changes the `PATH` of this process.

#![cfg(unix)]

mod scene;

use std::ffi::OsString;
use std::path::Path;

use scene::{first, ordinary, write_program, Scene};
use serde_json::json;
use workflow_core::forge::{resolve_gh, DefaultRun, Forge, GhRunner, SystemEnviron};
use workflow_core::git::{CwdRepr, GitCommand, GitOutput, GitRunner, SystemGit, Timeout};
use workflow_core::git_transitions::system_python;
use workflow_core::git_transitions_5c::materialize_pinned_worktree_at_commit;
use workflow_core::programs::{host_command, HostPrograms};
use workflow_core::pyfmt::os::rmtree_ignore_errors;
use workflow_core::temp::SystemTempRoot;

fn run(git: &SystemGit, place: Option<&Path>, args: &[&str], path: Option<OsString>) -> GitOutput {
    git.run(&GitCommand {
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        cwd: place.map(Path::to_owned),
        cwd_repr: CwdRepr::Path,
        env_remove: Vec::new(),
        env_set: path
            .map(|path| ("PATH".to_owned(), path.into_string().unwrap()))
            .into_iter()
            .collect(),
        stdin: None,
        timeout: Some(Timeout::Int(60)),
    })
    .unwrap()
}

#[test]
fn a_child_gets_the_path_outside_the_repository() {
    let scene = Scene::new("host-programs", &[]);
    let gh = scene.at("tools/gh");
    write_program(
        &gh,
        "#!/bin/sh\ngit --version >/dev/null || exit 1\nprintf %s \"$PATH\"\n",
    );
    let usual = ordinary();
    let text = usual.to_str().unwrap().to_owned();
    let main = scene.at("main");
    let head = scene.git(&["rev-parse", "HEAD"]);
    let forge = Forge {
        git: &SystemGit::default(),
        temp: &SystemTempRoot,
        environ: &SystemEnviron,
    };
    for entry in scene.entries() {
        std::env::set_var("PATH", first(&entry, &usual));
        let is_links = entry == scene.at("links");
        // The folder of links is outside, so it stays; the look-up of a name reads its links.
        let expected = if is_links {
            first(&entry, &usual).into_string().unwrap()
        } else {
            text.clone()
        };

        for place in ["main", "linked", "main/bin"] {
            let done = run(
                &SystemGit::default(),
                Some(&scene.at(place)),
                &["-c", "alias.x=!printf %s \"$PATH\"", "x"],
                None,
            );
            let shown = String::from_utf8(done.stdout).unwrap();
            // Git puts its own folder first.
            assert!(shown.ends_with(&expected), "{entry:?}: {shown}");
            assert!(
                !shown.contains(main.to_str().unwrap()),
                "{entry:?}: {shown}"
            );
        }

        // As the drivers call it: elsewhere, with a `PATH` that the call sets.
        let python = system_python(&main);
        let script = ["-c", "import os; print(os.environ['PATH'], end='')"];
        let done = run(&python, None, &script, std::env::var_os("PATH"));
        assert_eq!(done.stdout, expected.as_bytes(), "{entry:?}");

        // Git in a folder elsewhere, for the repository.
        let git = SystemGit::default();
        let copy = materialize_pinned_worktree_at_commit(&git, &SystemTempRoot, &main, &head);
        rmtree_ignore_errors(&copy.unwrap());
        assert_eq!(scene.started(), "", "{entry:?}");

        // A command for a folder that has a repository.
        for place in ["main", "linked", "main/bin"] {
            let place = scene.at(place);
            let mut git = host_command("git", Some(&place));
            let done = git.arg("--version").current_dir(&place).output().unwrap();
            assert!(done.stdout.starts_with(b"git version"), "{entry:?}");
            assert_eq!(scene.started(), "", "{entry:?}");
        }

        let programs = HostPrograms::of(&main).unwrap();
        let path = std::env::var_os("PATH");
        for name in scene::PROGRAMS {
            let usual = programs.which(name, Some(&usual)).unwrap();
            assert_eq!(programs.which(name, path.as_deref()).unwrap(), usual);
        }
        // A script gets no folder with such a link, and every other one as it is.
        let of_script = |path| programs.path_of_script(&["tar", "gzip"], path);
        assert_eq!(of_script(path.as_deref()).as_ref(), Some(&usual));
        assert_eq!(of_script(Some(&usual)).as_ref(), Some(&usual));
        let other = programs.path_of_script(&["sed"], path.as_deref());
        assert_eq!(other.unwrap().to_str(), Some(expected.as_str()));
        assert_eq!(of_script(Some(&entry)).unwrap(), "/nonexistent");
        assert_eq!(of_script(None), None);
        assert_eq!(scene.started(), "", "{entry:?}");

        // A `gh` of the repository is refused.
        if entry.as_encoded_bytes().starts_with(b"/") {
            let refused = resolve_gh(&forge, &main).unwrap_err();
            assert_eq!(refused.class_name(), "ForgeUndecidableError", "{entry:?}");
            let text = refused.message().to_string();
            assert!(text.contains("the repository or a worktree"), "{text}");
        }
        assert_eq!(scene.started(), "", "{entry:?}");

        let shown = DefaultRun.run_for(&main, &[json!(gh)], Timeout::Int(60));
        if !is_links {
            assert_eq!(shown.unwrap(), expected, "{entry:?}");
            assert_eq!(scene.started(), "", "{entry:?}");
        }
        scene.started();
    }
    std::env::set_var("PATH", &usual);

    // `git` asked from outside looks at the repository that it is asked about.
    let links = first(scene.at("main/bin").as_os_str(), &usual);
    let done = run(
        &SystemGit::default(),
        Some(&main),
        &["--version"],
        Some(links),
    );
    assert!(done.stdout.starts_with(b"git version"));

    // A repository around the one that is asked about counts too.
    let inner = scene.at("main/inner");
    std::fs::create_dir_all(&inner).unwrap();
    let done = run(&SystemGit::default(), Some(&inner), &["init", "-q"], None);
    assert_eq!(done.status, 0);
    let path = first(scene.at("linked/bin").as_os_str(), &usual);
    assert_eq!(
        HostPrograms::of(&inner).unwrap().path(Some(&path)),
        Some(usual.clone())
    );
    std::env::set_var("PATH", &path);
    let refused = resolve_gh(&forge, &inner).unwrap_err();
    std::env::set_var("PATH", &usual);
    let text = refused.message().to_string();
    assert!(text.contains("the repository or a worktree"), "{text}");
    // A place that is reached through a link lies in the repository too.
    let linked = HostPrograms::of(&scene.at("folder")).unwrap();
    assert_eq!(linked.path(Some(&path)), Some(usual.clone()));
    // Without a repository, only the folders that are not absolute go.
    let outside = HostPrograms::of(&scene.at("tools")).unwrap();
    assert_eq!(outside.path(Some(&path)), Some(path.clone()));
    let relative = first("bin".as_ref(), &first("".as_ref(), &path));
    assert_eq!(outside.path(Some(&relative)), Some(path));
    the_home_folder_is_no_checkout(&scene, &usual);
    gh_is_taken_only_from_an_absolute_folder(&scene, &usual);
    a_gh_of_the_repository_is_refused_without_git(&scene, &usual);
}

/// What `resolve_gh` says with this `PATH`. The scene lies in the temporary folder, so every `gh` of it is
/// refused, with its path.
fn gh_with(path: &OsString, repository: &Path) -> String {
    std::env::set_var("PATH", path);
    let forge = Forge {
        git: &SystemGit::default(),
        temp: &SystemTempRoot,
        environ: &SystemEnviron,
    };
    let refused = resolve_gh(&forge, repository).unwrap_err();
    refused.message().to_string()
}

/// One in an entry that is not absolute is passed over, wherever the command is started.
fn gh_is_taken_only_from_an_absolute_folder(scene: &Scene, usual: &OsString) {
    let (far, near) = (scene.at("far/gh"), scene.at("near"));
    write_program(&far, "#!/bin/sh\n");
    write_program(&near.join("bin/gh"), "#!/bin/sh\n");
    let before = std::env::current_dir().unwrap();
    for (place, entry) in [
        (near.clone(), "bin"),
        (near.clone(), "./bin"),
        (near.join("bin"), ""),
        (near.join("bin"), "."),
    ] {
        std::env::set_current_dir(&place).unwrap();
        let then = |rest: &str| first(entry.as_ref(), scene.at(rest).as_os_str());
        let said = gh_with(&then("far"), &scene.at("main"));
        assert!(said.contains(far.to_str().unwrap()), "{entry:?}: {said}");
        let said = gh_with(&then("none"), &scene.at("main"));
        assert_eq!(said, "gh is not installed (not found on PATH)", "{entry:?}");
    }
    std::env::set_current_dir(before).unwrap();
    std::env::set_var("PATH", usual);
}

/// The checkouts are read from the folders, so one is known also when no `git` can list them.
fn a_gh_of_the_repository_is_refused_without_git(scene: &Scene, usual: &OsString) {
    for (repository, folder) in [
        ("main", "main/bin"),
        ("main", "linked/bin"),
        ("linked", "main/bin"),
        ("main/inner", "main/bin"),
    ] {
        let folder = scene.at(folder);
        let said = gh_with(&folder.clone().into_os_string(), &scene.at(repository));
        let gh = folder.join("gh");
        assert!(said.contains(gh.to_str().unwrap()), "{said}");
        assert!(said.contains("the repository or a worktree"), "{said}");
    }
    assert_eq!(scene.started(), "");
    std::env::set_var("PATH", usual);
}

/// A repository in the home folder does not take the programs below it away. Every other one counts.
fn the_home_folder_is_no_checkout(scene: &Scene, usual: &OsString) {
    let own = std::env::var_os("HOME");
    let main = first(scene.at("main/bin").as_os_str(), usual);
    let linked = first(scene.at("linked/bin").as_os_str(), usual);
    let path =
        |place: &str, path: &OsString| HostPrograms::of(&scene.at(place)).unwrap().path(Some(path));

    std::env::set_var("HOME", scene.at("main"));
    for place in ["main", "main/bin", "linked"] {
        assert_eq!(path(place, &main).as_ref(), Some(&main), "{place}");
        assert_eq!(path(place, &linked).as_ref(), Some(usual), "{place}");
        let relative = first("bin".as_ref(), &first("".as_ref(), usual));
        assert_eq!(path(place, &relative).as_ref(), Some(usual), "{place}");
    }
    // The repository `inner` in the home folder counts.
    let inner = first(scene.at("main/inner").as_os_str(), &main);
    assert_eq!(path("main/inner", &inner).as_ref(), Some(&main));

    // A home folder inside a repository, and one that is not absolute.
    for home in [
        scene.at("main/bin").as_os_str(),
        "main".as_ref(),
        "".as_ref(),
    ] {
        std::env::set_var("HOME", home);
        assert_eq!(path("main", &main).as_ref(), Some(usual), "{home:?}");
    }
    match own {
        Some(own) => std::env::set_var("HOME", own),
        None => std::env::remove_var("HOME"),
    }
}
