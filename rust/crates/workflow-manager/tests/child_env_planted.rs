//! A `git`, `gh` or `zstd` of the target is not what is run on it, by the Manager's Git or by the
//! release's script, whatever form the PATH entry that reaches it has.
//!
//! The program has a `main` of its own: it is also the launcher that starts the script, and it
//! starts itself once per entry, with that PATH.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use workflow_manager::compatibility::run_git;
use workflow_manager::retention::launch_script;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

const BASE: &str = "WM_TEST_PLANTED_BASE";
const PROGRAMS: [&str; 3] = ["git", "gh", "zstd"];
const SCRIPT: &str = "import os, shutil
print(os.environ['PATH'])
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

/// What runs in target/ with one more entry in front of its PATH.
fn planted_child(base: &Path) {
    let target = base.join("target");
    let marker = target.join("ran");

    // The planted programs would run.
    assert!(Command::new("git")
        .arg("--version")
        .status()
        .unwrap()
        .success());
    assert!(marker.exists());
    fs::remove_file(&marker).unwrap();

    let interrupts = Interrupts::never();
    for raw in [false, true] {
        let args = ["rev-parse", "--show-toplevel"];
        let answer = run_git(&target, &args, None, raw, &interrupts).unwrap();
        assert_eq!(Path::new(answer.stdout.trim()), target);
    }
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
    assert_eq!(
        lines.next().unwrap(),
        env::var("WM_TEST_PLANTED_PATH").unwrap()
    );
    for found in lines.filter(|found| *found != "None") {
        assert!(
            !fs::canonicalize(found).unwrap().starts_with(&target),
            "{found}"
        );
    }
    assert!(!marker.exists());
}

fn no_planted_program_runs() {
    let made = env::temp_dir().join(format!("wm-child-env-{}", std::process::id()));
    fs::create_dir_all(made.join("target/bin")).unwrap();
    let base = fs::canonicalize(&made).unwrap();
    let target = base.join("target");
    fs::write(base.join("script.py"), SCRIPT).unwrap();
    std::os::unix::fs::symlink(target.join("bin"), base.join("link")).unwrap();
    let init = Command::new("git")
        .args(["init", "-q"])
        .arg(&target)
        .status();
    assert!(init.unwrap().success());
    // /bin/sh writes them: a file this process wrote could still be open in a child of another test.
    for folder in [target.clone(), target.join("bin")] {
        for name in PROGRAMS {
            let body = format!("#!/bin/sh\necho ran >> '{}/ran'\n", target.display());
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

    // As `child_env` leaves it: the absolute entries of the PATH of this process.
    let path = env::var_os("PATH").unwrap();
    let kept: Vec<PathBuf> = env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .collect();
    let cleaned = env::join_paths(kept).unwrap();
    let entries = [
        String::new(),
        ".".to_owned(),
        "bin".to_owned(),
        target.join("bin").display().to_string(),
        base.join("link").display().to_string(),
    ];
    for entry in &entries {
        let mut planted = std::ffi::OsString::from(format!("{entry}:"));
        planted.push(&path);
        let done = Command::new(env::current_exe().unwrap())
            .current_dir(&target)
            .env(BASE, &base)
            .env("WM_TEST_PLANTED_PATH", &cleaned)
            .env("PATH", planted)
            .output()
            .unwrap();
        let shown = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "{entry:?}: {shown}");
    }
    fs::remove_dir_all(&base).unwrap();
}
