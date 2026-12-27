//! Which entries of the PATH a program of the Manager gets, where names alone do not tell.
//!
//! The program has a `main` of its own: it starts itself in the places that the tests need.
#![cfg(target_os = "linux")]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{env, fs};

use workflow_manager::child_env::child_env;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["deleted", folder] => in_a_deleted_folder(Path::new(folder)),
        ["mounted", base] => below_two_names(Path::new(base)),
        _ => return run_all(),
    }
    ExitCode::SUCCESS
}

fn run_all() -> ExitCode {
    let Some(namespace) = namespace() else {
        eprintln!("no mount namespace can be made here");
        return ExitCode::FAILURE;
    };
    let made = env::temp_dir().join(format!("wm-child-env-entries-{}", std::process::id()));
    for folder in ["gone", "target/bin", "other"] {
        fs::create_dir_all(made.join(folder)).unwrap();
    }
    let base = fs::canonicalize(&made).unwrap();
    let own = env::current_exe().unwrap();
    let mut deleted = Command::new(&own);
    deleted.arg("deleted").arg(base.join("gone"));
    let mut mounted = Command::new(namespace[0]);
    mounted.args(&namespace[1..]).arg(&own).arg("mounted");
    mounted.arg(&base);
    let good = [deleted, mounted].map(|mut test| test.status().unwrap().success());
    fs::remove_dir_all(&base).unwrap();
    ExitCode::from(u8::from(good != [true, true]))
}

/// The command that makes the namespace, in CI with `sudo` where an ordinary user may not.
fn namespace() -> Option<Vec<&'static str>> {
    let user = vec!["unshare", "--user", "--map-root-user", "--mount"];
    let sudo = vec!["sudo", "-n", "unshare", "--mount"];
    let works = |command: &[&str]| {
        let mut probe = Command::new(command[0]);
        let probe = probe.args(&command[1..]).arg("true").output();
        probe.is_ok_and(|out| out.status.success())
    };
    if works(&user) {
        Some(user)
    } else {
        (env::var_os("CI").is_some() && works(&sudo)).then_some(sudo)
    }
}

/// The PATH for `target` where this process has the `entries`.
fn path_for(target: &Path, entries: &[PathBuf]) -> Vec<PathBuf> {
    env::set_var("PATH", env::join_paths(entries).unwrap());
    let environment = child_env(target);
    env::split_paths(environment.get(OsStr::new("PATH")).unwrap()).collect()
}

/// Where a relative target leads cannot be told there, so no entry is known to be outside it.
fn in_a_deleted_folder(folder: &Path) {
    let entries = [PathBuf::from("/usr/bin")];
    env::set_current_dir(folder).unwrap();
    assert_eq!(path_for(Path::new("target"), &entries), entries);
    fs::remove_dir(folder).unwrap();
    let nowhere = [PathBuf::from("/nonexistent")];
    assert_eq!(path_for(Path::new("target"), &entries), nowhere);
}

/// The target has a second name that is no link, as on a file system that ignores case.
fn below_two_names(base: &Path) {
    let [target, other] = ["target", "other"].map(|name| base.join(name));
    let mount = Command::new("mount")
        .arg("--bind")
        .args([&target, &other])
        .status();
    assert!(mount.unwrap().success());
    let outside = PathBuf::from("/usr/bin");
    let entries = [other.clone(), other.join("bin"), outside.clone()];
    assert_eq!(path_for(&target, &entries), [outside]);
}
