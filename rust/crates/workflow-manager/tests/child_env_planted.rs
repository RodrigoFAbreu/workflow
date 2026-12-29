//! A `git`, `gh`, `zstd` or Python of the repository is not what is run on it, by the Manager or by the
//! release's script, whatever form the PATH entry that reaches it has, and `GIT_DIR` names no other
//! repository. The repository is the target, its linked worktrees and the one around it.
//!
//! The program has a `main` of its own: it is also the launcher that starts the script, and it
//! starts itself once per entry, with that PATH.
#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use workflow_manager::compatibility::run_git;
use workflow_manager::retention::launch_script;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

const BASE: &str = "WM_TEST_PLANTED_BASE";
const PROGRAMS: [&str; 8] = [
    "git",
    "gh",
    "zstd",
    "python3",
    "python3.14",
    "python3.13",
    "python3.12",
    "python3.11",
];
const SCRIPT: &str = "import os, shutil
print(os.environ['PATH'])
print(os.environ.get('GIT_DIR'))
for name in ('git', 'gh', 'zstd'):
    print(shutil.which(name))
";

fn main() {
    start_launcher_if_asked();
    match env::var_os(BASE) {
        Some(base) => planted_child(&PathBuf::from(base)),
        None => no_planted_program_runs(),
    }
}

/// What runs in the target with one more entry in front of its PATH.
fn planted_child(base: &Path) {
    let target = base.join("outer/target");
    let marker = base.join("ran");

    // The planted programs would run.
    for name in ["git", "python3"] {
        let _ = Command::new(name).arg("--version").output().unwrap();
        assert!(marker.exists(), "{name}");
        fs::remove_file(&marker).unwrap();
    }

    let interrupts = Interrupts::never();
    for raw in [false, true] {
        let args = ["rev-parse", "--show-toplevel", "--absolute-git-dir"];
        let answer = run_git(&target, &args, None, raw, &interrupts).unwrap();
        let expected = format!("{0}\n{0}/.git\n", target.display());
        assert_eq!(answer.stdout, expected);
    }
    assert!(!marker.exists());

    let script = base.join("script.py");
    let done = launch_script(
        &target,
        &[],
        std::time::Duration::from_secs(60),
        &script,
        &interrupts,
    );
    let done = done.expect("the script runs");
    let out = String::from_utf8(done.stdout).unwrap();
    let mut lines = out.lines();
    assert_eq!(done.returncode, 0);
    let path = env::var("WM_TEST_PLANTED_PATH").unwrap();
    assert_eq!(lines.next().unwrap(), path);
    assert_eq!(lines.next().unwrap(), "None", "GIT_DIR");
    // The folder of the links stays on the PATH of the script, which looks its programs up itself.
    let is_whole = path.starts_with(base.join("tools").to_str().unwrap());
    for found in lines.filter(|found| *found != "None" && !is_whole) {
        assert!(
            !fs::canonicalize(found).unwrap().starts_with(base),
            "{found}"
        );
    }
    assert!(!marker.exists());

    let command = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_workflow-manager"));
        command.args(args).env("HOME", base.join("home"));
        command.output().unwrap()
    };
    let version = command(&["--version"]);
    assert!(version.status.success() && version.stdout.starts_with(b"workflow-manager "));
    let doctor = command(&["doctor", "."]);
    assert!(!doctor.stdout.is_empty() || !doctor.stderr.is_empty());
    assert!(!marker.exists());
}

fn git(folder: &Path, args: &[&str]) {
    let done = Command::new("git")
        .args(["-c", "user.name=a", "-c", "user.email=a@example.invalid"])
        .arg("-C")
        .arg(folder)
        .args(args)
        .status();
    assert!(done.unwrap().success(), "{args:?}");
}

fn no_planted_program_runs() {
    let made = env::temp_dir().join(format!("wm-child-env-{}", std::process::id()));
    // What a run that failed left behind.
    let _ = fs::remove_dir_all(&made);
    for folder in ["outer/target/bin", "outer/bin", "other", "tools", "home"] {
        fs::create_dir_all(made.join(folder)).unwrap();
    }
    let base = fs::canonicalize(&made).unwrap();
    let target = base.join("outer/target");
    let linked = base.join("linked");
    fs::write(base.join("script.py"), SCRIPT).unwrap();
    for folder in ["outer", "other", "outer/target"] {
        git(&base.join(folder), &["init", "-q"]);
    }
    git(&target, &["commit", "-q", "--allow-empty", "-m", "x"]);
    let worktree = [
        "worktree",
        "add",
        "-q",
        "--detach",
        linked.to_str().unwrap(),
    ];
    git(&target, &worktree);
    fs::create_dir(linked.join("bin")).unwrap();
    symlink(target.join("bin"), base.join("link")).unwrap();
    // /bin/sh writes them: a file this process wrote could still be open in a child of another test.
    let folders = [
        target.clone(),
        target.join("bin"),
        linked.join("bin"),
        base.join("outer/bin"),
    ];
    for folder in &folders {
        for name in PROGRAMS {
            let body = format!("#!/bin/sh\necho ran >> '{}/ran'\n", base.display());
            let made = Command::new("/bin/sh")
                .args([
                    "-c",
                    "printf '%s' \"$1\" > \"$2\" && chmod 755 \"$2\"",
                    "sh",
                    &body,
                ])
                .arg(folder.join(name))
                .status();
            assert!(made.unwrap().success());
        }
    }
    for name in PROGRAMS {
        symlink(target.join("bin").join(name), base.join("tools").join(name)).unwrap();
    }

    // As `child_env` leaves it: the absolute entries of the PATH of this process.
    let path = env::var_os("PATH").unwrap();
    let kept: Vec<PathBuf> = env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    let cleaned = env::join_paths(kept).unwrap().into_string().unwrap();
    let tools = base.join("tools").display().to_string();
    let entries = [
        String::new(),
        ".".to_owned(),
        "bin".to_owned(),
        target.join("bin").display().to_string(),
        base.join("link").display().to_string(),
        linked.join("bin").display().to_string(),
        base.join("outer/bin").display().to_string(),
        tools.clone(),
    ];
    for entry in &entries {
        let mut planted = std::ffi::OsString::from(format!("{entry}:"));
        planted.push(&path);
        let expected = if *entry == tools {
            format!("{tools}:{cleaned}")
        } else {
            cleaned.clone()
        };
        let done = Command::new(env::current_exe().unwrap())
            .current_dir(&target)
            .env(BASE, &base)
            .env("WM_TEST_PLANTED_PATH", expected)
            .env("GIT_DIR", base.join("other/.git"))
            .env("PATH", planted)
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "{entry:?}: {shown}");
    }
    fs::remove_dir_all(&base).unwrap();
}
