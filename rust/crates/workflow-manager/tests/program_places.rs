//! The folders whose programs are left out, for the worktrees that Git makes and for places that cannot
//! be read, and which settings of the environment a reading Git follows.
//!
//! One test only: it changes the environment of this process.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use workflow_core::programs::leads_into;
use workflow_manager::child_env::{child_env, program, target_folders};
use workflow_manager::compatibility::run_git;
use workflow_platform::process::Interrupts;

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn run(name: &str, place: &Path, args: &[&str]) {
    let done = Command::new(name).args(args).current_dir(place).status();
    assert!(done.unwrap().success(), "{name} {args:?}");
}

#[test]
fn places_and_settings() {
    let top = env::temp_dir().canonicalize().unwrap();
    let folder = Folder(top.join(format!("wm-program-places-{}", std::process::id())));
    let at = |name: &str| folder.0.join(name);
    for name in ["main", "home", "pipe", "pipes/.git"] {
        fs::create_dir_all(at(name)).unwrap();
    }
    for (name, _) in env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            env::remove_var(name);
        }
    }
    env::set_var("HOME", at("home"));
    let main = at("main");
    run("git", &main, &["init", "-q"]);
    let commit = ["commit", "-q", "--allow-empty", "-m", "x"];
    let person = ["-c", "user.name=a", "-c", "user.email=a@example.invalid"];
    run("git", &main, &[&person[..], &commit].concat());
    run(
        "git",
        &main,
        &["worktree", "add", "-q", "--detach", "../linked"],
    );

    // Of the folders above, one can be a repository of the computer.
    let folders = |place: &Path| {
        let found: BTreeSet<PathBuf> = target_folders(place).into_iter().collect();
        let own = found.into_iter().filter(|it| it.starts_with(&folder.0));
        own.collect::<Vec<_>>()
    };
    for place in [&main, &at("linked")] {
        assert_eq!(folders(place), [at("linked"), main.clone()], "{place:?}");
    }
    // Nobody writes to these.
    run("mkfifo", &at("pipe"), &[".git"]);
    assert_eq!(folders(&at("pipe")), [at("pipe")]);
    run("mkfifo", &at("pipes/.git"), &["commondir"]);
    assert_eq!(folders(&at("pipes")), [at("pipes")]);

    symlink("loop", at("loop")).unwrap();
    let usual = env::var_os("PATH").unwrap();
    let path = format!("{0}/loop:{0}/none", folder.0.display());
    env::set_var("PATH", &path);
    let env = child_env(&main);
    assert_eq!(env.get(OsStr::new("PATH")), Some(&path.into()));
    assert!(leads_into(Path::new("a\0b"), std::slice::from_ref(&main)));
    // A name with a slash is not looked up.
    let named = main.join("tool");
    assert_eq!(program(named.as_os_str(), &env, &main), named);
    env::set_var("PATH", usual);

    // A program that Git would start for `status`, from each place of a setting.
    let (watch, mark) = (at("watch"), at("mark"));
    let text = format!("#!/bin/sh\n: > '{}'\n", mark.display());
    let write = "printf %s \"$2\" > \"$1\"; chmod 755 \"$1\"";
    let named = watch.to_str().unwrap();
    run("sh", &main, &["-c", write, "sh", named, &text]);
    run("git", &main, &["config", "core.fsmonitor", named]);
    env::set_var("GIT_CONFIG_COUNT", "1");
    env::set_var("GIT_CONFIG_KEY_0", "core.fsmonitor");
    env::set_var("GIT_CONFIG_VALUE_0", named);
    env::set_var("GIT_CONFIG_PARAMETERS", format!("'core.fsmonitor={named}'"));
    let done = run_git(&main, &["status"], None, false, &Interrupts::never()).unwrap();
    assert_eq!(done.returncode, Some(0), "{done:?}");
    assert!(!mark.exists());
    run("git", &main, &["status", "-s"]);
    assert!(mark.exists());
}
