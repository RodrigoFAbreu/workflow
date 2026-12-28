//! `resolve_gh` branches the parity cases cannot reach, against the live Python 3.14: a `gh`
//! outside every temporary directory and repository that is world-writable or sits in a
//! world-writable directory, and one that is executable but unreadable. Every parity case runs
//! under the harness's temporary root, so a `gh` it creates is refused as "inside the
//! temporary directory" before these checks. The scratch directories live under Cargo's
//! `CARGO_TARGET_TMPDIR` (inside `target/`, never `/tmp`); a run whose target directory is
//! itself under a temporary root is skipped, as is a run without Python 3.14 (a failure when
//! CI is "true", like the other Python-gated tests).
//!
//! Also: the seams of `query_forge_pr_facts` (a canned `run` and `resolve`) never reach a
//! process, and `which` with an unset `PATH` searches `CS_PATH`.

mod frozen;

use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde_json::{json, Value};
use workflow_core::forge::{self, Forge, GhLocation, GhRunner, MapEnviron};
use workflow_core::git::{SystemGit, Timeout};
use workflow_core::temp::SystemTempRoot;
use workflow_core::wferr::Error;

fn skip(reason: &str) {
    assert!(
        std::env::var("CI").as_deref() != Ok("true"),
        "CI is true but: {reason}"
    );
    eprintln!("SKIP: {reason}");
}

fn python_314() -> bool {
    Command::new("python3")
        .args([
            "-c",
            "import sys; sys.exit(sys.version_info[:2] != (3, 14))",
        ])
        .status()
        .is_ok_and(|s| s.success())
}

fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .map(|l| l.split_whitespace().nth(1) == Some("0"))
        })
        .unwrap_or(false)
}

/// A fresh directory, removed on drop; [`Scratch::new`] makes one under `target/`.
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("forge-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Scratch(std::fs::canonicalize(&d).unwrap())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fn open_up(p: &Path) {
            if let Ok(m) = std::fs::symlink_metadata(p) {
                if m.is_dir() {
                    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700));
                    if let Ok(rd) = std::fs::read_dir(p) {
                        for e in rd.flatten() {
                            open_up(&e.path());
                        }
                    }
                } else if !m.file_type().is_symlink() {
                    let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        open_up(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// True when `dir` is under one of `_temp_roots()` of this process (then the checks under
/// test are unreachable here).
fn under_a_temp_root(dir: &Path) -> bool {
    let temp = SystemTempRoot;
    let git = SystemGit::default();
    let env = workflow_core::forge::SystemEnviron;
    let f = Forge {
        git: &git,
        temp: &temp,
        environ: &env,
    };
    forge::temp_roots(&f)
        .unwrap()
        .iter()
        .any(|r| forge::under(dir, r))
}

fn outcome(r: Result<GhLocation, Error>) -> String {
    match r {
        Ok(g) => format!("ok {} {}", g.path, g.sha256),
        Err(e) => format!("{}: {}", e.class_name(), e.message()),
    }
}

/// `resolve_gh(repo)` in Rust and in Python with `PATH` = `bin` then the inherited PATH.
fn both(repo: &Path, bin: &Path) -> (String, String) {
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let env = MapEnviron(vec![("PATH".into(), OsString::from(&path))]);
    let (git, temp) = (SystemGit::default(), SystemTempRoot);
    let f = Forge {
        git: &git,
        temp: &temp,
        environ: &env,
    };
    let rust = outcome(forge::resolve_gh(&f, repo));
    let scripts = frozen::scripts()
        .expect("the test checked the frozen scripts/")
        .display()
        .to_string();
    let script = format!(
        "import os, sys\nsys.path.insert(0, {scripts:?})\nsys.dont_write_bytecode = True\n\
         import workflow_forge as f\nfrom pathlib import Path\n\
         os.environ['PATH'] = {path:?}\n\
         try:\n    g = f.resolve_gh(Path({repo:?}))\n    print('ok', g['path'], g['sha256'], end='')\n\
         except Exception as e:\n    print('%s: %s' % (type(e).__name__, e), end='')\n",
        repo = repo.display().to_string(),
    );
    let out = Command::new("python3")
        .args(["-c", &script])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    (rust, String::from_utf8(out.stdout).unwrap())
}

fn write_gh(dir: &Path, mode: u32) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let gh = dir.join("gh");
    std::fs::write(&gh, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&gh, std::fs::Permissions::from_mode(mode)).unwrap();
    gh
}

#[test]
fn resolve_gh_refusals_outside_the_temporary_directories_equal_python() {
    if !python_314() {
        skip("python3 is not 3.14");
        return;
    }
    if frozen::scripts().is_none() {
        skip("the frozen scripts/ is unavailable");
        return;
    }
    let s = Scratch::new("resolve");
    if under_a_temp_root(&s.0) {
        eprintln!("SKIP: the target directory is under a temporary root");
        return;
    }
    // a repository of its own in the temporary folder: the checkout around `target/` is not around it
    let repo = std::env::temp_dir().join(format!("forge-resolve-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&repo);
    std::fs::create_dir_all(&repo).unwrap();
    let holder = Scratch(std::fs::canonicalize(&repo).unwrap());
    let repo = &holder.0;
    let init = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo)
        .status()
        .unwrap();
    assert!(init.success());
    // a world-writable directory
    let ww_dir = s.0.join("ww-dir");
    write_gh(&ww_dir, 0o755);
    std::fs::set_permissions(&ww_dir, std::fs::Permissions::from_mode(0o777)).unwrap();
    let (rust, python) = both(repo, &ww_dir);
    assert!(python.contains("world-writable"), "{python}");
    assert_eq!(rust, python);
    // a world-writable executable in a private directory
    let ww_file = s.0.join("ww-file");
    write_gh(&ww_file, 0o757);
    let (rust, python) = both(repo, &ww_file);
    assert!(python.contains("world-writable"), "{python}");
    assert_eq!(rust, python);
    // a sticky world-writable directory is still world-writable
    let sticky = s.0.join("sticky");
    write_gh(&sticky, 0o755);
    std::fs::set_permissions(&sticky, std::fs::Permissions::from_mode(0o1777)).unwrap();
    let (rust, python) = both(repo, &sticky);
    assert_eq!(rust, python);
    // a symlink in a private directory to a world-writable executable
    let link_dir = s.0.join("link");
    std::fs::create_dir_all(&link_dir).unwrap();
    std::os::unix::fs::symlink(ww_file.join("gh"), link_dir.join("gh")).unwrap();
    let (rust, python) = both(repo, &link_dir);
    assert!(python.contains("ww-file/gh"), "{python}");
    assert_eq!(rust, python);
    // a symlink in a private directory to an executable in a world-writable one
    std::fs::remove_file(link_dir.join("gh")).unwrap();
    std::os::unix::fs::symlink(ww_dir.join("gh"), link_dir.join("gh")).unwrap();
    let (rust, python) = both(repo, &link_dir);
    assert!(python.contains("world-writable"), "{python}");
    assert_eq!(rust, python);
    // a clean location: the path and the sha256
    let clean = s.0.join("clean");
    write_gh(&clean, 0o755);
    let (rust, python) = both(repo, &clean);
    assert!(python.starts_with("ok "), "{python}");
    assert_eq!(rust, python);
    // executable but unreadable: the OSError of `read_bytes` (root reads anything)
    if !is_root() {
        let unreadable = s.0.join("unreadable");
        write_gh(&unreadable, 0o111);
        let (rust, python) = both(repo, &unreadable);
        assert!(python.starts_with("PermissionError"), "{python}");
        assert_eq!(rust, python);
    }
}

struct Refuse;

impl GhRunner for Refuse {
    fn run(&self, _: &[Value], _: Timeout) -> Result<String, Error> {
        panic!("no process may run in this test");
    }
}

struct Canned(std::cell::RefCell<Vec<(Vec<Value>, Timeout)>>);

impl GhRunner for Canned {
    fn run(&self, argv: &[Value], timeout: Timeout) -> Result<String, Error> {
        self.0.borrow_mut().push((argv.to_vec(), timeout));
        Ok("[]".into())
    }
}

#[test]
fn query_with_canned_seams_runs_no_gh() {
    let git = workflow_core::git::FakeGit::new();
    git.push(Ok(workflow_core::git::GitOutput::ok(
        b"https://github.com/o/n.git\n",
    )));
    let (temp, env) = (
        SystemTempRoot,
        MapEnviron(vec![("PATH".into(), OsString::new())]),
    );
    let f = Forge {
        git: &git,
        temp: &temp,
        environ: &env,
    };
    let fixed = |_: &Path| {
        Ok(GhLocation {
            path: "/fake/gh".into(),
            sha256: "00".into(),
        })
    };
    let canned = Canned(Default::default());
    let commit = json!("0123456789abcdef0123456789abcdef01234567");
    let out =
        forge::query_forge_pr_facts(&f, Path::new("/r"), &commit, &canned, Some(&fixed)).unwrap();
    assert_eq!(out["facts"]["state"], "none");
    assert_eq!(out["gh_path"], "/fake/gh");
    // "[]" is not the owner-type answer: the owner type is unknown, the query still answers
    assert_eq!(out["owner_type"], Value::Null);
    assert_eq!(
        out["owner_argv"],
        json!([
            "/fake/gh",
            "repo",
            "view",
            "o/n",
            "--json",
            "isInOrganization"
        ])
    );
    let calls = canned.0.borrow();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].0[0], "/fake/gh");
    assert_eq!(calls[0].0[4], "o/n");
    assert_eq!(calls[0].1, Timeout::Int(30));
    assert_eq!(Value::Array(calls[1].0.clone()), out["owner_argv"]);
    assert_eq!(calls[1].1, Timeout::Int(30));
    // only `git remote get-url origin` ran; resolve_gh was replaced
    assert_eq!(git.calls().len(), 1);
    assert_eq!(git.calls()[0].args, ["remote", "get-url", "origin"]);
    // an empty PATH: resolve_gh refuses before any gh could run
    let git = workflow_core::git::FakeGit::new();
    git.push(Ok(workflow_core::git::GitOutput::ok(
        b"https://github.com/o/n\n",
    )));
    let f = Forge {
        git: &git,
        temp: &temp,
        environ: &env,
    };
    let err = forge::query_forge_pr_facts(&f, Path::new("/r"), &commit, &Refuse, None).unwrap_err();
    assert_eq!(err.class_name(), "ForgeUnavailableError");
    assert_eq!(err.message(), "gh is not installed (not found on PATH)");
}

#[test]
fn which_with_unset_path_searches_cs_path() {
    // `PATH` unset: Python's shutil.which falls back to os.confstr("CS_PATH"), "/bin:/usr/bin".
    let none = MapEnviron(Vec::new());
    let sh = forge::which(&none, "sh").unwrap();
    assert_eq!(sh, Some(OsString::from("/bin/sh")));
    // an empty PATH finds nothing; a PATH of only an empty entry searches the working directory
    let empty = MapEnviron(vec![("PATH".into(), OsString::new())]);
    assert_eq!(forge::which(&empty, "sh").unwrap(), None);
}
