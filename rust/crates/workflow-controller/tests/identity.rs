//! Which calls start `git`, for `identity` and `handoff`: a parity case compares answers, not
//! process starts. The other scenarios of `tests/test_identity.py` and `tests/test_handoff.py` are
//! the `c3-` parity cases.

mod own_home;
mod program;

use own_home::OwnHome;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{json, Value};

use program::write_program;

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");
const BUILD_INFO: &str = "site/controller/BUILD_INFO.json";

/// A directory in which the parity shim runs with a `git` on its `PATH` that records its arguments
/// and then runs the real one.
struct Spy(PathBuf);

impl Drop for Spy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Spy {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c3-spy-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let spy = Spy(dir.canonicalize().unwrap());
        std::fs::create_dir(spy.dir()).unwrap();
        std::fs::create_dir(spy.0.join("bin")).unwrap();
        let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|dir| dir.join("git"))
            .find(|git| git.is_file())
            .expect("git is on PATH");
        let text = format!(
            "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
            spy.0.join("calls").display(),
            real.display()
        );
        let git = spy.0.join("bin/git");
        write_program(&git, &text);
        spy
    }

    /// The working directory.
    fn dir(&self) -> PathBuf {
        self.0.join("work")
    }

    /// `program` in the working directory, with no Git configuration of the user.
    fn command(&self, program: &str) -> Command {
        let mut command = Command::new(program);
        for (name, _) in std::env::vars_os() {
            if name.to_string_lossy().starts_with("GIT_") {
                command.env_remove(name);
            }
        }
        command
            .current_dir(self.dir())
            .own_home(&self.0)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null");
        command
    }

    /// Runs the real `git`, unrecorded.
    fn git(&self, args: &[&str]) {
        let done = self.command("git").args(args).status().unwrap();
        assert!(done.success(), "git {args:?}");
    }

    /// The answers of the steps and what `git` was called with, one line for each call.
    fn script(&self, steps: Value) -> (Value, String) {
        let calls = self.0.join("calls");
        let _ = std::fs::remove_file(&calls);
        let mut child = self
            .command(SHIM)
            .env("PATH", self.0.join("bin"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = json!({"op": "identity.script", "args": [steps]}).to_string();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(request.as_bytes()).unwrap();
        drop(stdin);
        let done = child.wait_with_output().unwrap();
        assert!(done.status.success());
        let text = String::from_utf8(done.stdout).unwrap();
        let answers = serde_json::from_str(text.strip_prefix("#json\n").unwrap()).unwrap();
        (answers, std::fs::read_to_string(calls).unwrap_or_default())
    }
}

/// An installed package in `site`, built clean from commit `bbb...`.
fn package(spy: &Spy, generation: i64) {
    let write = |path: &str, text: &str| {
        let path = spy.dir().join("site").join(Path::new(path));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    };
    let build = json!({
        "schema_version": 1, "name": "workflow-controller", "version": "1.2.3",
        "source_commit": "b".repeat(40), "source_dirty": false, "package_digest": "d".repeat(64),
        "build_origin": "local", "release_tag": null,
    });
    let info = "workflow_controller-1.2.3.dist-info";
    write("controller/__init__.py", "");
    write("controller/BUILD_INFO.json", &build.to_string());
    let generation = json!({ "generation": generation });
    write("controller/GENERATION.json", &generation.to_string());
    write(
        &format!("{info}/METADATA"),
        "Name: workflow-controller\nVersion: 1.2.3\n",
    );
    write(&format!("{info}/RECORD"), "controller/__init__.py,,\n");
}

/// `ResolveRuntimeTest::test_a_package_inside_a_git_work_tree_makes_no_git_call` and
/// `test_site_packages_inside_a_checkout_without_build_info_is_unidentified`.
#[test]
fn a_package_is_resolved_without_git() {
    let spy = Spy::new();
    spy.git(&["init", "-q", "."]);
    package(&spy, 1);
    let (answers, calls) = spy.script(json!([["identity.resolve_runtime", "site"]]));
    assert_eq!(answers[0][2][0], "package");
    assert_eq!(calls, "");

    std::fs::remove_file(spy.dir().join(BUILD_INFO)).unwrap();
    let (answers, calls) = spy.script(json!([["identity.resolve_runtime", "site"]]));
    assert_eq!(answers[0][2][0], "unidentified");
    let reason = answers[0][2][3].as_str().unwrap();
    assert!(reason.contains("neither an installed"), "{reason}");
    assert_eq!(calls, "");
}

/// `ResolveRuntimeTest::test_a_checkout_with_planted_valid_build_info_is_unidentified`.
#[test]
fn build_info_in_a_checkout_is_ambiguous_without_asking_git() {
    let spy = Spy::new();
    package(&spy, 1);
    spy.git(&["init", "-q", "site"]);
    let pyproject = "[project]\nversion = \"1.2.3\"\n";
    std::fs::write(spy.dir().join("site/pyproject.toml"), pyproject).unwrap();
    let (answers, calls) = spy.script(json!([["identity.resolve_runtime", "site"]]));
    assert_eq!(answers[0][2][0], "unidentified");
    let reason = answers[0][2][3].as_str().unwrap();
    assert!(reason.contains("delete it to run from source"), "{reason}");
    assert_eq!(calls, "");

    // The recorder does see the calls for a checkout.
    std::fs::remove_file(spy.dir().join(BUILD_INFO)).unwrap();
    spy.git(&["-C", "site", "add", "-A"]);
    let (answers, calls) = spy.script(json!([["identity.resolve_runtime", "site"]]));
    assert_eq!(answers[0][2][0], "source");
    assert_eq!(
        calls,
        "-C site rev-parse --show-toplevel\n\
         -C site ls-files --error-unmatch controller/__init__.py\n"
    );
}

/// `PackageHandoffTest::test_equal_newer_older_and_missing`.
#[test]
fn a_package_handoff_is_detected_without_git() {
    let spy = Spy::new();
    spy.git(&["init", "-q", "."]);
    package(&spy, 2);
    let detect = |generation: i64| {
        let identity = json!({
            "generation": generation, "source_root": "/snapshot", "origin_source_root": "site",
            "source_kind": "package", "source_commit": "a".repeat(40),
            "generation_source": "package", "pinned_at": "2024-01-01T00:00:00Z",
            "runtime_kind": "package", "version": "1.2.3",
        });
        json!(["handoff.detect", identity, "site"])
    };
    let (answers, calls) = spy.script(json!([detect(2), detect(1), detect(3)]));
    assert_eq!(answers[0][2], json!(null));
    let (from, to) = ("a".repeat(40), "b".repeat(40));
    assert_eq!(
        answers[1][2],
        json!([1, from, 2, to, "site", "1.2.3", "1.2.3"])
    );
    assert_eq!(answers[2][2]["class"], "GenerationHandoffPendingError");
    assert_eq!(calls, "");

    std::fs::remove_dir_all(spy.dir().join("site/controller")).unwrap();
    let (answers, _) = spy.script(json!([detect(2)]));
    assert_eq!(answers[0][2]["class"], "SourceSnapshotError");
    assert_eq!(answers[0][2]["evidence"]["raised_by"], "detect");
}
