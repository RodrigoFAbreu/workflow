//! Step 5a: the git and interpreter calls each ported function makes (argv,
//! environment, order, error texts) and the branches the parity cases cannot
//! reach with a real repository (a supersession chain whose messages would need
//! their own commit ids, the 120-second timeout, a failing `os.replace`).
//! Each expectation was read from the Python line named next to it.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde_json::{json, Value};
use workflow_core::git::{FakeGit, GitCommand, GitOutput, RunFailure};
use workflow_core::git_transitions as t;
use workflow_core::pyfmt::os::py_realpath;
use workflow_core::temp::FixedRootTemp;

type Answer = Result<GitOutput, RunFailure>;

fn ok(s: &str) -> Answer {
    Ok(GitOutput::ok(s.as_bytes()))
}

fn fail(status: i32, stderr: &str) -> Answer {
    Ok(GitOutput::failed(status, stderr.as_bytes()))
}

fn argv(c: &GitCommand) -> Vec<&str> {
    c.args.iter().map(String::as_str).collect()
}

const ROOT: &str = "/repo";

fn scratch(name: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!("wf5a-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn chain_tip_is_false_only_when_another_candidate_supersedes_the_commit() {
    // workflow_state.py:15445-15470: one `_commit_trailers` (two git calls) per other candidate.
    let git = FakeGit::new();
    git.push(ok("s\n")).push(ok("Workflow-Supersedes: other\n"));
    git.push(ok("s\n")).push(ok("Workflow-Supersedes: aaa\n"));
    let cands = ["aaa".to_string(), "bbb".to_string(), "ccc".to_string()];
    let tip = t::bundle_generation_record_chain_tip(&git, Path::new(ROOT), "aaa", "w/1", &cands);
    assert!(!tip.unwrap(), "ccc supersedes aaa");
    assert_eq!(
        git.calls().len(),
        4,
        "aaa itself is skipped, no call for it"
    );
    assert_eq!(argv(&git.calls()[0]), ["log", "-1", "--format=%B", "bbb"]);
    assert_eq!(argv(&git.calls()[2]), ["log", "-1", "--format=%B", "ccc"]);
}

#[test]
fn chain_tip_stops_at_the_first_superseding_candidate() {
    let git = FakeGit::new();
    git.push(ok("s\n")).push(ok("Workflow-Supersedes: aaa\n"));
    let cands = ["bbb".to_string(), "ccc".to_string()];
    let tip = t::bundle_generation_record_chain_tip(&git, Path::new(ROOT), "aaa", "v", &cands);
    assert!(!tip.unwrap());
    assert_eq!(git.calls().len(), 2);
}

#[test]
fn registered_worktrees_parse_blank_lines_and_keys_without_values() {
    // workflow_state.py:7178-7196: `partition(" ")`, a later key replaces an earlier one in place.
    let git = FakeGit::new();
    git.push(ok(
        "worktree /a\nHEAD abc\nbare\n\n  \nworktree /b\nworktree /c\ndetached\n",
    ));
    let list = t::registered_worktrees(&git, Path::new(ROOT)).unwrap();
    let shown: Vec<Value> = list.into_iter().map(Value::Object).collect();
    assert_eq!(
        Value::Array(shown),
        json!([
            {"worktree": "/a", "HEAD": "abc", "bare": ""},
            {"worktree": "/c", "detached": ""}
        ])
    );
    assert_eq!(argv(&git.calls()[0]), ["worktree", "list", "--porcelain"]);
}

#[test]
fn registered_worktrees_use_unicode_line_and_blank_rules() {
    // `str.splitlines()` breaks at U+2028 and `line.strip()` removes U+00A0-class spaces.
    let git = FakeGit::new();
    git.push(ok("worktree /a\u{2028}\u{3000}\nworktree /b"));
    let list = t::registered_worktrees(&git, Path::new(ROOT)).unwrap();
    assert_eq!(list.len(), 2);
}

#[test]
fn committed_blob_issues_three_probes_with_a_str_cwd() {
    // workflow_state.py:7983-7995
    let git = FakeGit::new();
    git.push(ok("sha\n")).push(ok("")).push(ok("bytes"));
    let blob = t::committed_blob(&git, Path::new(ROOT), "main", "a/b").unwrap();
    assert_eq!(blob, Some(b"bytes".to_vec()));
    let calls = git.calls();
    assert_eq!(
        argv(&calls[0]),
        ["rev-parse", "--verify", "-q", "main^{commit}"]
    );
    assert_eq!(argv(&calls[1]), ["cat-file", "-e", "main:a/b"]);
    assert_eq!(argv(&calls[2]), ["cat-file", "blob", "main:a/b"]);
}

#[test]
fn committed_blob_unreadable_names_rev_path_cwd_and_stripped_lossy_stderr() {
    let git = FakeGit::new();
    git.push(ok("sha\n"))
        .push(ok(""))
        .push(Ok(GitOutput::failed(128, b" bad \xff\xfe\n")));
    let e = t::committed_blob(&git, Path::new("/r//x/"), "m", "p").unwrap_err();
    assert_eq!(e.class_name(), "LifecycleStateUnreadableError");
    assert_eq!(
        e.message(),
        "cannot read m:p in /r/x (bad \u{fffd}\u{fffd})"
    );
}

#[test]
fn origination_failure_wraps_the_called_process_text() {
    // workflow_state.py:5648-5656
    let git = FakeGit::new();
    git.push(fail(128, "fatal\n"));
    let e = t::origination_reference_commits(&git, Path::new(ROOT), "s.json").unwrap_err();
    assert_eq!(e.class_name(), "CheckpointOriginationUnprovableError");
    assert_eq!(
        e.message(),
        "origination reference could not be resolved for 's.json': Command '['git', 'rev-list', \
         '--all', '--full-history', '--', 's.json']' returned non-zero exit status 128."
    );
    assert_eq!(
        argv(&git.calls()[0]),
        ["rev-list", "--all", "--full-history", "--", "s.json"]
    );
}

#[test]
fn path_set_difference_sorts_and_prints_by_code_point() {
    // `os.fsdecode`: a non-UTF-8 byte is U+DC00+byte, which sorts after U+D7FF and before U+E000;
    // `repr` shows it as `\udcXX`.
    let git = FakeGit::new();
    let mut out = b"b\0".to_vec();
    out.extend_from_slice(b"a\xff\0\0\xee\x80\x80\0z\0");
    git.push(Ok(GitOutput::ok(&out)));
    let e = t::assert_staged_path_set_within(&git, Path::new(ROOT), &["z".into()]).unwrap_err();
    assert_eq!(e.class_name(), "UnexpectedStagedPathSetError");
    assert_eq!(
        e.message(),
        "staged diff includes unexpected paths ['a\\udcff', 'b', '\\ue000'], \
         outside the resolved approval-commit member set ['z']"
    );
    assert_eq!(
        argv(&git.calls()[0]),
        [
            "diff",
            "--no-renames",
            "--name-only",
            "-z",
            "--cached",
            "HEAD"
        ]
    );
}

#[test]
fn fsdecode_escapes_each_invalid_byte() {
    assert_eq!(
        t::fsdecode(b"a\xff\xe2\x82"),
        vec![97, 0xdcff, 0xdce2, 0xdc82]
    );
    assert_eq!(t::fsdecode("é".as_bytes()), vec![0xe9]);
}

#[test]
fn committed_path_set_message_names_the_commit_and_both_sets() {
    let git = FakeGit::new();
    git.push(ok("x\0y\0"));
    let e = t::assert_committed_path_set_matches(&git, Path::new(ROOT), "abc", &["y".into()])
        .unwrap_err();
    assert_eq!(
        e.message(),
        "commit abc's own changed-path set includes unexpected paths ['x'], outside the resolved \
         approval-commit member set ['y']"
    );
    assert_eq!(
        argv(&git.calls()[0]),
        [
            "diff-tree",
            "--no-commit-id",
            "--name-only",
            "-z",
            "-r",
            "abc"
        ]
    );
}

#[test]
fn rollback_resets_before_it_writes() {
    // workflow_state.py:3109-3114: `git reset HEAD~1` or `git reset HEAD`, then the bytes.
    let dir = scratch("rollback");
    for (created, target) in [(true, "HEAD~1"), (false, "HEAD")] {
        let git = FakeGit::new();
        git.push(ok(""));
        t::rollback_plan_approval_write(&git, &dir, "s.json", b"pre", created).unwrap();
        assert_eq!(argv(&git.calls()[0]), ["reset", target]);
        assert_eq!(std::fs::read(dir.join("s.json")).unwrap(), b"pre");
    }
    let git = FakeGit::new();
    git.push(fail(128, ""));
    std::fs::write(dir.join("s.json"), "keep").unwrap();
    assert!(t::rollback_plan_approval_write(&git, &dir, "s.json", b"x", true).is_err());
    assert_eq!(std::fs::read(dir.join("s.json")).unwrap(), b"keep");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn materialize_publishes_through_a_counter_named_temp_and_leaves_no_temp() {
    let dir = scratch("materialize");
    let temp = FixedRootTemp::new(&dir);
    let content = b"committed bytes\n";
    let digest = {
        use sha2::{Digest, Sha256};
        Sha256::digest(content)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let git = FakeGit::new();
    git.push(Ok(GitOutput::ok(content)));
    t::materialize_plan_approval_state(&git, &temp, &dir, "c", &digest, "s.json").unwrap();
    assert_eq!(std::fs::read(dir.join("s.json")).unwrap(), content);
    let leftovers: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(leftovers, vec![OsStr::new("s.json").to_owned()]);
    assert_eq!(argv(&git.calls()[0]), ["show", "c:s.json"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn materialize_removes_its_temp_when_the_replace_fails() {
    // `os.replace(tmp, <directory>)` fails: the temp is unlinked and the OSError text names both paths.
    let dir = scratch("materialize-fail");
    std::fs::create_dir(dir.join("s.json")).unwrap();
    let temp = FixedRootTemp::new(&dir);
    let git = FakeGit::new();
    git.push(Ok(GitOutput::ok(b"x")));
    let digest = "2d711642b726b04401627ca9fbac32f5c8530fb1903cc4db02258717921a4881";
    let e =
        t::materialize_plan_approval_state(&git, &temp, &dir, "c", digest, "s.json").unwrap_err();
    assert_eq!(e.class_name(), "IsADirectoryError");
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![OsStr::new("s.json").to_owned()]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn driver_runs_isolated_with_only_path_and_a_120_second_timeout() {
    // workflow_state.py:13326-13336: env is {"PATH": ...} plus `extra_env`; `-I -B -S <driver>`.
    let dir = scratch("driver");
    let temp = FixedRootTemp::new(&dir);
    let python = FakeGit::new();
    python.push(ok("{\"status\": \"OK\", \"n\": 1}\n"));
    let extra = [("FOO".to_string(), "bar".to_string())];
    let got = t::run_verifier_driver(&python, &temp, Path::new("."), "print(1)", &extra).unwrap();
    assert_eq!(got, json!({"status": "OK", "n": 1}));
    let call = &python.calls()[0];
    assert_eq!(&argv(call)[..3], ["-I", "-B", "-S"]);
    assert!(argv(call)[3].ends_with("/wfo-verifier-driver-00000001/run_verifier.py"));
    assert_eq!(call.cwd, None);
    assert!(call.env_set.contains(&("FOO".into(), "bar".into())));
    assert!(call.env_set.iter().any(|(k, _)| k == "PATH"));
    assert_eq!(call.timeout, Some(workflow_core::git::Timeout::Int(120)));
    assert!(std::env::vars().all(|(k, _)| call.env_remove.contains(&k)));
    assert!(
        !dir.join("wfo-verifier-driver-00000001").exists(),
        "driver dir removed"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn driver_timeout_reports_the_python_text_and_still_removes_the_directory() {
    let dir = scratch("driver-timeout");
    let temp = FixedRootTemp::new(&dir);
    let python = FakeGit::new();
    python.push(Err(RunFailure::TimedOut));
    let e = t::run_verifier_driver(&python, &temp, Path::new("."), "x", &[]).unwrap_err();
    assert_eq!(e.class_name(), "TimeoutExpired");
    assert!(e
        .message()
        .ends_with("run_verifier.py']' timed out after 120 seconds"));
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn evidence_runner_uses_scripts_as_cwd_and_the_wfr69_prefix() {
    // workflow_state.py:12229-12251
    let dir = scratch("evidence");
    let temp = FixedRootTemp::new(&dir);
    let python = FakeGit::new();
    python.push(ok("{\"ok\": true, \"detail\": \"\"}\n"));
    let got = t::load_and_run_named_test(&python, &temp, Path::new("/repo/x"), "m.C.t").unwrap();
    assert_eq!(got, (true, json!("")));
    let call = &python.calls()[0];
    assert_eq!(
        call.cwd.as_deref().map(|p| p.as_os_str().as_bytes()),
        Some(&b"/repo/x/scripts"[..])
    );
    assert!(argv(call)[3].contains("wfr69-evidence-driver-"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn realpath_follows_symlinks_collapses_dotdot_and_survives_loops() {
    let dir = scratch("realpath");
    std::fs::create_dir_all(dir.join("real/sub")).unwrap();
    std::os::unix::fs::symlink("real/sub", dir.join("link")).unwrap();
    std::os::unix::fs::symlink("loop2", dir.join("loop1")).unwrap();
    std::os::unix::fs::symlink("loop1", dir.join("loop2")).unwrap();
    let base = py_realpath(dir.as_os_str().as_bytes()).unwrap();
    let with = |tail: &str| {
        let mut p = dir.as_os_str().as_bytes().to_vec();
        p.extend_from_slice(tail.as_bytes());
        py_realpath(&p).unwrap()
    };
    let mut expected = base.clone();
    expected.extend_from_slice(b"/real/sub");
    assert_eq!(with("/link"), expected);
    let mut up = base.clone();
    up.extend_from_slice(b"/real");
    assert_eq!(with("/link/.."), up);
    assert_eq!(with("/missing/x/../y"), [&base[..], b"/missing/y"].concat());
    // A loop leaves the link where Python's `seen` table stops.
    assert_eq!(with("/loop1"), [&base[..], b"/loop1"].concat());
    assert_eq!(py_realpath(b"/..").unwrap(), b"/");
    assert_eq!(py_realpath(b"//a").unwrap(), b"/a");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn field_diff_follows_python_set_and_membership_semantics_on_wrong_shapes() {
    // `[1]` against `{"a": 1}`: the keys 1 and "a" each differ in membership, so Python succeeds.
    let git = FakeGit::new();
    git.push(ok("parent\n"))
        .push(ok("{\"work_items\": {\"w\": [1]}}"))
        .push(ok("{\"work_items\": {\"w\": {\"a\": 1}}}"));
    let got = t::work_item_field_diff(&git, Path::new(ROOT), "c", "w").unwrap();
    assert_eq!(got, vec![json!("a"), json!(1)]);
    // `["a"]` against `["a"]`: no key differs in membership, so `.get` is reached on a list.
    let git = FakeGit::new();
    git.push(ok("parent\n"))
        .push(ok("{\"work_items\": {\"w\": [\"a\"]}}"))
        .push(ok("{\"work_items\": {\"w\": [\"a\"]}}"));
    let e = t::work_item_field_diff(&git, Path::new(ROOT), "c", "w").unwrap_err();
    assert_eq!(e.message(), "'list' object has no attribute 'get'");
}

#[test]
fn version_key_handles_unicode_digits_and_python_int_limits() {
    let key = |v: &str| t::workflow_release_version_key(&json!(v)).unwrap();
    assert_eq!(key("2.10.0"), Some(vec![json!(2), json!(10), json!(0)]));
    assert_eq!(key("\u{663}-\u{664}"), Some(vec![json!(3), json!(4)]));
    assert_eq!(key("1..2"), None);
    let e = t::workflow_release_version_key(&json!("\u{b2}")).unwrap_err();
    assert_eq!(
        e.message(),
        "invalid literal for int() with base 10: '\u{b2}'"
    );
}

#[test]
fn a_repository_at_a_non_utf8_path_is_refused_by_the_text_mode_toplevel_read() {
    // `_git_identity` reads `--show-toplevel` in text mode first: the strict decode fails exactly as Python's.
    let base = scratch("nonutf8");
    let dir = base.join(OsStr::from_bytes(b"repo-\xff"));
    std::fs::create_dir(&dir).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&dir)
        .status()
        .unwrap();
    assert!(init.success());
    let e = t::git_identity(&workflow_core::git::SystemGit::default(), &dir).unwrap_err();
    assert_eq!(e.class_name(), "UnicodeDecodeError");
    assert!(e
        .message()
        .starts_with("'utf-8' codec can't decode byte 0xff in position"));
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn probed_worktree_matching_compares_real_paths_as_bytes() {
    // Two spellings of one non-UTF-8 directory resolve to the same bytes, as Python's equal
    // surrogate-escaped strings do; a different directory does not match.
    let base = scratch("probe-bytes");
    let real = base.join(OsStr::from_bytes(b"r\xff"));
    std::fs::create_dir(&real).unwrap();
    std::fs::create_dir(base.join(".git")).ok();
    std::os::unix::fs::symlink(&real, base.join("link")).unwrap();
    let a = py_realpath(real.as_os_str().as_bytes()).unwrap();
    let b = py_realpath(base.join("link").as_os_str().as_bytes()).unwrap();
    assert_eq!(a, b);
    assert!(a.ends_with(b"r\xff"));
    std::fs::remove_dir_all(&base).unwrap();
}

#[test]
fn mixed_str_and_int_ids_sort_in_document_order_not_hash_order() {
    // `DIV-HASH-SEED-ORDER`: Python's operand order here follows the string hash seed; Rust names
    // the first comparison `keys[1] < keys[0]` of the first-appearance order.
    let state = |items: &str| format!("{{\"work_items\": {items}}}");
    let run = |before: &str, after: &str| {
        let git = FakeGit::new();
        git.push(ok("parent\n"))
            .push(ok(&state(before)))
            .push(ok(&state(after)));
        t::forbidden_state_mutation(&git, Path::new(ROOT), "c", "w").unwrap_err()
    };
    let e = run("[1]", "{\"a\": 1}");
    assert_eq!(
        e.message(),
        "'<' not supported between instances of 'str' and 'int'"
    );
    let e = run("{\"a\": 1}", "[1]");
    assert_eq!(
        e.message(),
        "'<' not supported between instances of 'int' and 'str'"
    );
}
