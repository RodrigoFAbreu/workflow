//! The cases that the Workflow, the Workflow Manager and the Workflow Controller share for the look-up of
//! a program and for the variables that it gets, on what the Manager itself gives and starts. The program
//! of the cases is here the `git` of `run_git` and the `python3` of `launch_script`.
//!
//! The program has a `main` of its own: it is also the launcher that starts a script, and it changes its
//! own environment.
#![cfg(unix)]

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;
use std::{env, fs};

use serde_json::Value;
use workflow_manager::child_env::{child_env, target_folders};
use workflow_manager::compatibility::run_git;
use workflow_manager::retention::{launch_script, LaunchError};
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap()
}

fn items(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

/// It tells who it is: as `git` at once, as a Python to the question for the version and as the script.
const PROGRAM: &str = "#!/bin/sh
case $3 in -c) printf '3.14\\n%s' \"$0\";; *) printf %s \"$0\";; esac
";

impl Folder {
    /// The layout of the cases with programs that are called `name`.
    fn new(layout: &Value, name: &str) -> Folder {
        let made = format!("wm-program-cases-{}-{name}", std::process::id());
        let folder = Folder(env::temp_dir().canonicalize().unwrap().join(made));
        let called = |file: &str| file.strip_suffix("/tool").map(|at| format!("{at}/{name}"));
        for name in items(&layout["folders"]) {
            fs::create_dir_all(folder.at(text(name))).unwrap();
        }
        for (name, content) in layout["files"].as_object().unwrap() {
            fs::write(folder.at(name), folder.filled(text(content))).unwrap();
        }
        for name in items(&layout["programs"]) {
            // `sh` writes it: a child could still have a descriptor of ours when it is started.
            let write = "printf %s \"$2\" > \"$1\"; chmod 755 \"$1\"";
            let done = Command::new("/bin/sh")
                .args(["-c", write, "sh"])
                .arg(folder.at(&called(text(name)).unwrap()))
                .arg(PROGRAM)
                .status();
            assert!(done.unwrap().success());
        }
        for link in items(&layout["links"]) {
            let [from, to] = [0, 1].map(|at| {
                let name = text(&link[at]);
                called(name).unwrap_or_else(|| name.to_owned())
            });
            symlink(to, folder.at(&from)).unwrap();
        }
        folder
    }

    fn at(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn filled(&self, content: &str) -> String {
        content.replace("{top}", self.0.to_str().unwrap())
    }

    /// The place of a case, whose home folder and `PATH` this process gets.
    fn enter(&self, case: &Value) -> PathBuf {
        env::set_var("HOME", self.at(case["home"].as_str().unwrap_or("plain")));
        match case["path"].as_str() {
            Some(path) => env::set_var("PATH", self.filled(path)),
            None => env::remove_var("PATH"),
        }
        self.at(text(&case["place"]))
    }
}

fn main() {
    start_launcher_if_asked();
    let cases = include_str!("../../workflow-core/tests/data/program_cases.json");
    let cases: Value = serde_json::from_str(cases).unwrap();
    // Before the first case: they start `sh`, and a case can have no `PATH`.
    let folder = Folder::new(&cases["layout"], "git");
    let python = Folder::new(&cases["layout"], "python3");

    for case in items(&cases["folders"]) {
        let place = folder.enter(case);
        let found: BTreeSet<PathBuf> = target_folders(&place).into_iter().collect();
        let own = found.into_iter().filter(|it| it.starts_with(&folder.0));
        let mut wanted: BTreeSet<PathBuf> = items(&case["is"])
            .iter()
            .map(|name| folder.at(text(name)))
            .collect();
        // The place itself counts too, also without a repository. The home folder never does.
        let resolved = place.canonicalize().unwrap_or(place);
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        if home.canonicalize().unwrap() != resolved {
            wanted.insert(resolved);
        }
        assert_eq!(own.collect::<BTreeSet<_>>(), wanted, "{case}");
    }

    for case in items(&cases["path"]) {
        let kept = child_env(&folder.enter(case)).remove(OsStr::new("PATH"));
        let wanted = case["is"].as_str().map(|path| folder.filled(path).into());
        assert_eq!(kept, wanted as Option<OsString>, "{case}");
    }

    let never = Interrupts::never();
    let script = python.at("plain/script.py");
    fs::write(&script, "").unwrap();
    for case in items(&cases["program"]) {
        let called = |folder: &Folder, name: &str| {
            let file = case["is"].as_str()?.strip_suffix("tool")?;
            Some(folder.at(&format!("{file}{name}")))
        };
        let place = folder.enter(case);
        let done = run_git(&place, &["status"], None, false, &never).unwrap();
        let found = done.returncode.map(|_| PathBuf::from(done.stdout));
        assert_eq!(found, called(&folder, "git"), "{case}");

        let place = python.enter(case);
        let found = launch_script(&place, &[], Duration::from_secs(60), &script, &never);
        let found = match found {
            Ok(done) => Some(PathBuf::from(String::from_utf8(done.stdout).unwrap())),
            Err(LaunchError::NoPython(refusal)) => {
                let why = "there is no python3, python3.14, python3.13, python3.12 or python3.11";
                assert!(refusal.cause.starts_with(why), "{refusal:?}");
                let left_out = case["left_out"].as_str().map(|file| {
                    let file = file.strip_suffix("tool").unwrap();
                    python.filled(&format!(" ({file}python3 is not used: "))
                });
                assert_eq!(
                    refusal.cause.contains(" is not used: "),
                    left_out.is_some(),
                    "{case}"
                );
                assert!(refusal.cause.contains(&left_out.unwrap_or_default()));
                None
            }
            Err(error) => panic!("{error:?}: {case}"),
        };
        assert_eq!(found, called(&python, "python3"), "{case}");
    }

    for (names, stays) in [("kept", true), ("not_kept", false)] {
        for name in items(&cases[names]).iter().map(text) {
            if !["PATH", "HOME"].contains(&name) {
                env::set_var(name, "x");
            }
            let is_there = child_env(Path::new("/")).contains_key(OsStr::new(name));
            assert_eq!(is_there, stays, "{name}");
        }
    }
    println!("the shared cases hold");
}
