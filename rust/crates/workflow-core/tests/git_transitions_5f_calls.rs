//! Slice 5f: the git calls of `load_pre_amendment_snapshot` and `stage_plan_approval_commit_paths`,
//! argv and environment, recorded on a scratch repository. The parity cases cannot set `GIT_*`
//! variables, so this is where the `literal_pathspec_env()` of the Python's `ls-tree`, `add` and
//! `rm --cached` calls (the three conflicting pathspec variables removed) is pinned, next to the
//! argv `git --literal-pathspecs ...` and the plain `cat-file -p` / `diff` calls without it.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde_json::{json, Value};
use workflow_core::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use workflow_core::git_transitions_5f::{
    load_pre_amendment_snapshot, stage_plan_approval_commit_paths,
};

struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wc-5f-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Recording {
    inner: SystemGit,
    calls: Mutex<Vec<(Vec<String>, Vec<String>)>>,
}

impl GitRunner for Recording {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        self.calls
            .lock()
            .unwrap()
            .push((cmd.args.clone(), cmd.env_remove.clone()));
        self.inner.run(cmd)
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn repo(tag: &str) -> TestDir {
    let d = TestDir::new(tag);
    git(&d.0, &["init", "-q", "-b", "main"]);
    git(&d.0, &["config", "user.name", "T"]);
    git(&d.0, &["config", "user.email", "t@example.com"]);
    std::fs::write(d.0.join("plan.md"), "plan\n").unwrap();
    std::fs::write(d.0.join("reg.json"), "{\"a\": 1}\n").unwrap();
    git(&d.0, &["add", "-A"]);
    git(&d.0, &["commit", "-q", "-m", "c0"]);
    d
}

const LITERAL_ENV: [&str; 3] = [
    "GIT_GLOB_PATHSPECS",
    "GIT_NOGLOB_PATHSPECS",
    "GIT_ICASE_PATHSPECS",
];

fn removed(env: &[String]) -> Vec<&str> {
    let mut v: Vec<&str> = env.iter().map(String::as_str).collect();
    v.sort_unstable();
    v
}

#[test]
fn the_snapshot_reads_literally_then_by_blob() {
    let d = repo("snap");
    let commit = git(&d.0, &["rev-parse", "HEAD"]);
    let plan_blob = git(&d.0, &["rev-parse", "HEAD:plan.md"]);
    let reg_blob = git(&d.0, &["rev-parse", "HEAD:reg.json"]);
    let rec = Recording {
        inner: SystemGit::default(),
        calls: Mutex::new(Vec::new()),
    };
    let entry = json!({
        "superseded_plan_approval": {"review_content_manifest": [
            {"path": "plan.md", "blob": plan_blob}, {"path": "reg.json", "blob": reg_blob}]},
        "pre_amendment_approval_commit": commit,
    });
    let (text, registry) = load_pre_amendment_snapshot(
        &rec,
        &d.0,
        &json!("wi"),
        &json!("plan.md"),
        &json!("reg.json"),
        &entry,
    )
    .unwrap();
    assert_eq!(text, "plan\n");
    assert_eq!(registry, json!({"a": 1}));
    let calls = rec.calls.lock().unwrap();
    let argv: Vec<Value> = calls.iter().map(|(a, _)| json!(a)).collect();
    assert_eq!(
        argv,
        vec![
            json!(["--literal-pathspecs", "ls-tree", commit, "--", "plan.md"]),
            json!(["cat-file", "-p", plan_blob]),
            json!(["--literal-pathspecs", "ls-tree", commit, "--", "reg.json"]),
            json!(["cat-file", "-p", reg_blob]),
        ]
    );
    let mut sorted = LITERAL_ENV.to_vec();
    sorted.sort_unstable();
    assert_eq!(removed(&calls[0].1), sorted);
    assert!(calls[1].1.is_empty());
    assert_eq!(removed(&calls[2].1), sorted);
    assert!(calls[3].1.is_empty());
}

#[test]
fn staging_adds_and_removes_literally() {
    let d = repo("stage");
    std::fs::write(d.0.join("plan.md"), "plan 2\n").unwrap();
    std::fs::remove_file(d.0.join("reg.json")).unwrap();
    let rec = Recording {
        inner: SystemGit::default(),
        calls: Mutex::new(Vec::new()),
    };
    stage_plan_approval_commit_paths(&rec, &d.0, &[json!("plan.md"), json!("reg.json")]).unwrap();
    let calls = rec.calls.lock().unwrap();
    let mut sorted = LITERAL_ENV.to_vec();
    sorted.sort_unstable();
    let add = calls
        .iter()
        .find(|(a, _)| a.get(1).map(String::as_str) == Some("add"))
        .expect("an add");
    assert_eq!(add.0, ["--literal-pathspecs", "add", "--", "plan.md"]);
    assert_eq!(removed(&add.1), sorted);
    let rm = calls
        .iter()
        .find(|(a, _)| a.get(1).map(String::as_str) == Some("rm"))
        .expect("an rm");
    assert_eq!(
        rm.0,
        [
            "--literal-pathspecs",
            "rm",
            "--cached",
            "-q",
            "--ignore-unmatch",
            "--",
            "reg.json"
        ]
    );
    assert_eq!(removed(&rm.1), sorted);
    let staged = git(&d.0, &["diff", "--cached", "--name-only"]);
    assert_eq!(staged, "plan.md\nreg.json");
}
