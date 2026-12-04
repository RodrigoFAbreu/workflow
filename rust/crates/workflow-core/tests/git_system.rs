//! `SystemGit` against a scratch repository.

use std::path::{Path, PathBuf};

use workflow_core::git::*;
use workflow_core::temp::{SystemTempRoot, TempRoot};

fn git(repo: &Path, args: &[&str]) -> GitOutput {
    let out = probe(&SystemGit::default(), repo, args).expect("git runs");
    assert_eq!(
        out.status,
        0,
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn commit(repo: &Path, file: &str, body: &[u8], msg: &str) {
    std::fs::write(repo.join(file), body).unwrap();
    git(repo, &["add", &format!("./{file}")]);
    git(
        repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "-m",
            msg,
        ],
    );
}

fn scratch_repo() -> PathBuf {
    let dir = SystemTempRoot.make_dir("wf-core-git-").unwrap();
    git(&dir, &["init", "-q"]);
    dir
}

fn text(out: &GitOutput) -> String {
    String::from_utf8(out.stdout.clone())
        .unwrap()
        .trim()
        .to_owned()
}

#[test]
fn init_commit_and_rev_parse() {
    let repo = scratch_repo();
    commit(&repo, "a.txt", b"one\n", "one");
    let head = hardened_run(&SystemGit::default(), &["rev-parse", "HEAD"], &repo).unwrap();
    assert_eq!(head.len(), 41);
    assert!(head.ends_with('\n'));
    let bytes = hardened_run_bytes(&SystemGit::default(), &["show", "HEAD:a.txt"], &repo).unwrap();
    assert_eq!(bytes, b"one\n");
    let p = probe(
        &SystemGit::default(),
        &repo,
        &["rev-parse", "--verify", "-q", "nope^{commit}"],
    )
    .unwrap();
    assert_eq!(p.status, 1);
    let e = hardened_run(
        &SystemGit::default(),
        &["rev-parse", "--verify", "nope"],
        &repo,
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "CalledProcessError");
    assert!(e.to_string().starts_with(
        "Command '['rev-parse', '--verify', 'nope']' returned non-zero exit status 128"
    ));
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn hardened_reads_ignore_replace_refs_and_plain_probes_do_not() {
    let repo = scratch_repo();
    commit(&repo, "a.txt", b"real\n", "real");
    let real = text(&git(&repo, &["rev-parse", "HEAD"]));
    commit(&repo, "a.txt", b"other\n", "other");
    let other = text(&git(&repo, &["rev-parse", "HEAD"]));
    git(&repo, &["replace", &real, &other]);
    let plain = text(&git(
        &repo,
        &["cat-file", "-p", &format!("{real}^{{tree}}")],
    ));
    let hardened = run_text(
        &SystemGit::default(),
        &[
            "git",
            "--no-replace-objects",
            "cat-file",
            "-p",
            &format!("{real}^{{tree}}"),
        ],
        &repo,
        GitEnv::Inherit,
    )
    .unwrap();
    let via_seam = hardened_run(
        &SystemGit::default(),
        &["cat-file", "-p", &format!("{real}^{{tree}}")],
        &repo,
    )
    .unwrap();
    assert_eq!(via_seam, hardened);
    assert_ne!(
        plain,
        via_seam.trim(),
        "replacement must be invisible to hardened reads"
    );
    std::fs::remove_dir_all(&repo).unwrap();
}

#[test]
fn stdin_and_literal_pathspec_and_diff() {
    let repo = scratch_repo();
    commit(&repo, ":x", b"colon\n", "colon");
    let sha = run_with_input(
        &SystemGit::default(),
        &["git", "hash-object", "--stdin", "-t", "blob"],
        &repo,
        b"abc",
    )
    .unwrap();
    assert_eq!(sha.trim(), "f2ba8f84ab5c1bce84a7b441cb1959cfc7093b7f");
    let ls = run_text(
        &SystemGit::default(),
        &["git", "--literal-pathspecs", "ls-tree", "HEAD", "--", ":x"],
        &repo,
        GitEnv::LiteralPathspec,
    )
    .unwrap();
    assert!(ls.ends_with("\t:x\n"), "{ls:?}");
    std::fs::write(repo.join("b"), b"1\n").unwrap();
    std::fs::write(repo.join("c"), b"2\n").unwrap();
    let diff = pinned_git_diff(
        &SystemGit::default(),
        &["--no-index", "b", "c"],
        &repo,
        ("a/", "b/"),
    )
    .unwrap();
    assert!(String::from_utf8(diff)
        .unwrap()
        .starts_with("diff --git a/b b/c\n"));
    let e = pinned_git_diff(
        &SystemGit::default(),
        &["--bogus-option"],
        &repo,
        ("a/", "b/"),
    )
    .unwrap_err();
    assert_eq!(e.class_name(), "RuntimeError");
    assert!(e.to_string().starts_with("git diff failed ("));
    std::fs::remove_dir_all(&repo).unwrap();
}
