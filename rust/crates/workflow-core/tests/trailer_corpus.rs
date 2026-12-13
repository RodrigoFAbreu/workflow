//! The Rust trailer parse against the recorded Python results of the private,
//! local trailer corpus (1859 commit messages of the Controller and Manager
//! histories, with `_commit_trailers`' answer for each). The corpus is not part
//! of this repository: the test skips, loudly, when the file is absent, and
//! `WF_TRAILER_CORPUS` points it elsewhere. Lanes run it locally before a merge. After a merge,
//! the `Trailer corpus` workflow runs it from an encrypted copy
//! (`tests/data/trailer_corpus.jsonl.xz.gpg`, docs/rust-port/GOLDENS.md) with
//! `WF_TRAILER_CORPUS_REQUIRED=1`, which turns the skip into a failure, and
//! `WF_TRAILER_CORPUS_REDACT=1`, which keeps commit content out of a failure
//! message (only the record index and sha are printed).
//!
//! Each message becomes a commit in a scratch repository (`git commit-tree` of the
//! empty tree, message from stdin, so its bytes are stored verbatim) and
//! `trailers::commit_trailers` reads it back, exactly the two git calls the
//! Python makes.

use std::path::{Path, PathBuf};

use serde_json::Value;
use workflow_core::git::{CwdRepr, GitCommand, GitRunner, SystemGit};
use workflow_core::temp::{SystemTempRoot, TempRoot};
use workflow_core::trailers::commit_trailers;

/// Removes a scratch directory when dropped, a failed assertion included (`/tmp` is RAM).
struct Remove(std::path::PathBuf);

impl Drop for Remove {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const DEFAULT_CORPUS: &str =
    "/home/rodrigo/.local/share/rust-migration/baseline/controller-trailers/trailers.jsonl";

/// What an absent corpus means: `Ok` is a loud skip, `Err` a failure (the REQUIRED flag).
fn absent_corpus(required: bool, path: &Path) -> Result<(), String> {
    if required {
        Err(format!(
            "trailer corpus {} is absent and WF_TRAILER_CORPUS_REQUIRED is set",
            path.display()
        ))
    } else {
        Ok(())
    }
}

/// An environment flag is on when it is set to a non-empty value other than `0`.
fn flag(value: Option<&str>) -> bool {
    matches!(value, Some(v) if !v.is_empty() && v != "0")
}

/// The failure line of one record: its position and sha only when `redact`, otherwise the
/// trailers of both sides as well.
fn difference(
    redact: bool,
    index: usize,
    repo: &Value,
    sha: &Value,
    got: &[(&str, &str)],
    want: &[(&str, &str)],
) -> String {
    if redact {
        format!("record {index} (sha {sha})")
    } else {
        format!("{repo} {sha}: rust {got:?} python {want:?}")
    }
}

fn b64(s: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes().filter(|&c| c != b'=') {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("bad base64"),
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    out
}

fn git(repo: &Path, args: &[&str], stdin: Option<&[u8]>) -> Vec<u8> {
    let cmd = GitCommand {
        args: args.iter().map(|s| s.to_string()).collect(),
        cwd: Some(repo.to_path_buf()),
        cwd_repr: CwdRepr::Path,
        env_remove: Vec::new(),
        env_set: Vec::new(),
        stdin: stdin.map(<[u8]>::to_vec),
        timeout: None,
    };
    let out = SystemGit::default().run(&cmd).expect("git runs");
    assert_eq!(
        out.status,
        0,
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

#[test]
fn rust_trailers_equal_the_recorded_python_result_for_every_record() {
    let path =
        PathBuf::from(std::env::var("WF_TRAILER_CORPUS").unwrap_or_else(|_| DEFAULT_CORPUS.into()));
    let required = flag(std::env::var("WF_TRAILER_CORPUS_REQUIRED").ok().as_deref());
    let redact = flag(std::env::var("WF_TRAILER_CORPUS_REDACT").ok().as_deref());
    let Ok(text) = std::fs::read_to_string(&path) else {
        if let Err(message) = absent_corpus(required, &path) {
            panic!("{message}");
        }
        eprintln!(
            "SKIP: trailer corpus {} is absent (private, local only)",
            path.display()
        );
        return;
    };
    // A hermetic git: no user or system configuration, fixed identity.
    for (k, v) in [
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ("GIT_AUTHOR_NAME", "t"),
        ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
        ("GIT_COMMITTER_NAME", "t"),
        ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
        ("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z"),
        ("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z"),
    ] {
        std::env::set_var(k, v);
    }
    let repo = SystemTempRoot.make_dir("wf-trailer-corpus-").unwrap();
    let _cleanup = Remove(repo.clone());
    git(&repo, &["init", "-q"], None);
    let tree = String::from_utf8(git(&repo, &["mktree"], Some(b"")))
        .unwrap()
        .trim()
        .to_owned();

    let system = SystemGit::default();
    let (mut total, mut equal) = (0usize, 0usize);
    let mut wrong = Vec::new();
    for (index, line) in text.lines().filter(|l| !l.trim().is_empty()).enumerate() {
        let rec: Value = serde_json::from_str(line).expect("corpus line is JSON");
        let message = b64(rec["message_b64"].as_str().expect("message_b64"));
        let sha = String::from_utf8(git(
            &repo,
            &["commit-tree", &tree, "-F", "-"],
            Some(&message),
        ))
        .unwrap()
        .trim()
        .to_owned();
        let got = match commit_trailers(&system, &repo, &sha) {
            Ok(got) => got,
            Err(_) if redact => panic!("record {index}: the Rust parse failed (redacted)"),
            Err(e) => panic!("Rust parse: {e:?}"),
        };
        let want = rec["python_commit_trailers"]
            .as_object()
            .expect("python_commit_trailers");
        // Same keys, same values, same insertion order.
        let want: Vec<(&str, &str)> = want
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect();
        let got: Vec<(&str, &str)> = got.iter().collect();
        total += 1;
        if got == want {
            equal += 1;
        } else {
            wrong.push(difference(
                redact,
                index,
                &rec["repo"],
                &rec["sha"],
                &got,
                &want,
            ));
        }
    }
    eprintln!("trailer corpus: {equal} of {total} records equal");
    assert!(total > 0, "the corpus file is empty");
    assert!(
        wrong.is_empty(),
        "{} differ, first: {:?}",
        wrong.len(),
        wrong.iter().take(3).collect::<Vec<_>>()
    );
}

#[test]
fn an_absent_corpus_skips_unless_required() {
    let p = Path::new("/nonexistent/trailers.jsonl");
    assert_eq!(absent_corpus(false, p), Ok(()));
    assert!(absent_corpus(true, p).unwrap_err().contains("is absent"));
}

#[test]
fn flags_read_unset_empty_and_zero_as_off() {
    assert!(!flag(None) && !flag(Some("")) && !flag(Some("0")));
    assert!(flag(Some("1")) && flag(Some("true")));
}

#[test]
fn a_redacted_difference_names_no_content() {
    let (repo, sha) = (Value::from("r"), Value::from("abc"));
    let got = [("Workflow-Secret", "hunter2")];
    let want = [("Workflow-Other", "x")];
    let redacted = difference(true, 7, &repo, &sha, &got, &want);
    assert_eq!(redacted, "record 7 (sha \"abc\")");
    assert!(!redacted.contains("hunter2") && !redacted.contains("Workflow-"));
    assert!(difference(false, 7, &repo, &sha, &got, &want).contains("hunter2"));
}
