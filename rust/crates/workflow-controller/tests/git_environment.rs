//! What a Git command of the Controller gets from the environment and the configuration.

mod program;
mod scratch_repo;

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use program::write_program;
use scratch_repo::{git, Folder};

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");

/// The answer of one function, called with these variables of the environment.
fn ask(op: &str, args: serde_json::Value, env: &[(&str, &Path)]) -> String {
    let mut child = Command::new(SHIM)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .envs(env.iter().copied())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = serde_json::json!({"op": op, "args": args}).to_string();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(request.as_bytes()).unwrap();
    drop(stdin);
    String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
}

/// A repository with one commit of this subject.
fn repository(folder: &Folder, name: &str, subject: &str) -> std::path::PathBuf {
    let file = folder.write(&format!("{name}/file"), subject);
    let repo = file.parent().unwrap().to_owned();
    git(&repo, &["init", "-q", "--initial-branch=main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", subject]);
    repo
}

/// The subject of `HEAD` through each of the two runners that read the target.
fn subjects(repo: &Path, env: &[(&str, &Path)]) -> [String; 2] {
    let log = ["log", "-1", "--format=%s", "HEAD"];
    [
        ask(
            "gitrepo.call",
            serde_json::json!(["commit_subject", repo, "HEAD"]),
            env,
        ),
        ask(
            "evidence.call",
            serde_json::json!(["_run_git", repo, log]),
            env,
        ),
    ]
}

#[test]
fn a_command_reads_the_repository_of_its_folder() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "its own subject");
    let other = repository(&folder, "other", "another subject");
    let dot_git = other.join(".git");
    let index = dot_git.join("index");
    let settings: [&[(&str, &Path)]; 3] = [
        &[("GIT_DIR", &dot_git), ("GIT_WORK_TREE", &other)],
        &[("GIT_COMMON_DIR", &dot_git)],
        &[("GIT_INDEX_FILE", &index)],
    ];
    for env in settings {
        for answer in subjects(&own, env) {
            assert!(answer.contains("its own subject"), "{env:?}: {answer}");
        }
        let changes = serde_json::json!(["tracked_changes", own]);
        let changes = ask("gitrepo.call", changes, env);
        assert_eq!(changes, "#json\n[]", "{env:?}");
    }
}

#[test]
fn the_variables_of_a_parent_have_no_say_in_a_trailer_read() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "subject\n\nKey: its own");
    let other = repository(&folder, "other", "subject\n\nKey: another");
    let dot_git = other.join(".git");
    git(&other, &["config", "trailer.separators", "="]);
    let settings: [&[(&str, &Path)]; 2] = [
        &[("GIT_DIR", &dot_git)],
        &[
            ("GIT_CONFIG_COUNT", Path::new("1")),
            ("GIT_CONFIG_KEY_0", Path::new("trailer.separators")),
            ("GIT_CONFIG_VALUE_0", Path::new("=")),
        ],
    ];
    for env in settings {
        for op in ["evidence.call", "gitrepo.call"] {
            let args = serde_json::json!(["commit_trailers", own, "HEAD"]);
            let answer = ask(op, args, env);
            assert!(answer.contains("its own"), "{op} {env:?}: {answer}");
        }
    }
}

#[test]
fn an_object_is_read_as_itself() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "the first subject");
    let first = git(&repo, &["rev-parse", "HEAD"]);
    git(
        &repo,
        &["commit", "-q", "--amend", "-m", "the second subject"],
    );
    git(&repo, &["replace", &first, "HEAD"]);
    git(&repo, &["reset", "-q", "--soft", &first]);
    assert_eq!(
        git(&repo, &["log", "-1", "--format=%s"]),
        "the second subject"
    );
    for answer in subjects(&repo, &[]) {
        assert!(answer.contains("the first subject"), "{answer}");
    }
}

#[test]
fn a_program_of_the_settings_runs_only_for_a_change() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "subject");
    git(&repo, &["branch", "next"]);
    let seen = folder.path().join("seen");
    let program = folder.path().join("program");
    let line = format!("#!/bin/sh\necho \"${{0##*/}}\" >> '{}'\n", seen.display());
    write_program(&program, &line);
    for hook in ["post-index-change", "post-checkout"] {
        write_program(&repo.join(".git/hooks").join(hook), &line);
    }
    git(
        &repo,
        &["config", "core.fsmonitor", program.to_str().unwrap()],
    );
    // The same content at another time makes a status write the index when it may.
    let old = fs::File::options().write(true).open(repo.join("file"));
    let old = old.unwrap();
    old.set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();

    let index = fs::read(repo.join(".git/index")).unwrap();
    for name in ["tracked_changes", "untracked_files", "head_state"] {
        ask("gitrepo.call", serde_json::json!([name, repo]), &[]);
    }
    let status = serde_json::json!(["_run_git", repo, ["status"]]);
    ask("evidence.call", status, &[]);
    assert!(!seen.exists(), "{}", fs::read_to_string(&seen).unwrap());
    assert!(fs::read(repo.join(".git/index")).unwrap() == index);

    ask(
        "gitrepo.call",
        serde_json::json!(["switch", repo, "next"]),
        &[],
    );
    let seen = fs::read_to_string(&seen).unwrap();
    assert!(seen.contains("post-checkout"), "{seen}");
}

/// The private copy of the index that a script of the Workflow reads is one of the target's own index.
#[test]
fn a_script_reads_the_index_of_its_repository() {
    let folder = Folder::new();
    let own = repository(&folder, "own", "subject");
    let other = repository(&folder, "other", "subject");
    folder.write("other/another", "");
    git(&other, &["add", "another"]);
    let index = other.join(".git/index");
    let script = "import subprocess\nprint(subprocess.check_output(['git', 'ls-files']))\n";
    let args =
        serde_json::json!(["run_in_private_copy", own, {"tools/a.py": script}, "tools/a.py", []]);
    let answer = ask("contract.call", args, &[("GIT_INDEX_FILE", &index)]);
    assert!(
        answer.contains("file") && !answer.contains("another"),
        "{answer}"
    );
}

/// What a landed commit is judged by: its trailers, tree, parents and changed files.
#[test]
fn a_commit_is_judged_by_its_own_content() {
    let folder = Folder::new();
    let repo = repository(&folder, "repo", "init");
    let base = git(&repo, &["rev-parse", "HEAD"]);
    folder.write("repo/first", "");
    git(&repo, &["add", "first"]);
    git(&repo, &["commit", "-q", "-m", "subject\n\nKey: first"]);
    let tip = git(&repo, &["rev-parse", "HEAD"]);
    let reads = [
        serde_json::json!(["commit_trailers", repo, tip]),
        serde_json::json!(["tree_of", repo, tip]),
        serde_json::json!(["commit_parents", repo, tip]),
        serde_json::json!(["diff_name_status", repo, base, tip]),
    ];
    let judge = || reads.clone().map(|args| ask("gitrepo.call", args, &[]));
    let before = judge();
    assert!(before[0].contains("first") && before[3].contains("first"));
    git(&repo, &["checkout", "-q", "--orphan", "other"]);
    folder.write("repo/second", "");
    git(&repo, &["add", "second"]);
    git(&repo, &["commit", "-q", "-m", "subject\n\nKey: second"]);
    git(&repo, &["replace", &tip, "HEAD"]);
    assert!(git(&repo, &["log", "-1", &tip]).contains("Key: second"));
    assert_eq!(judge(), before);
}
