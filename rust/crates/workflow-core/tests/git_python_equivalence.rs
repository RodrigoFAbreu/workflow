//! Compares what the frozen Python would run (and raise) with what the Rust
//! seam builds (and raises). Python is the real `scripts/workflow_state.py`
//! and `scripts/workflow_fingerprint.py`, with `subprocess.run` recorded.
//! Skipped, loudly, when `python3` or the scripts are not available.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use workflow_core::git::*;
use workflow_core::pyfmt::decode_utf8_strict;
use workflow_core::temp::{SystemTempRoot, TempRoot};

const INJECTED: [(&str, &str); 5] = [
    ("GIT_GLOB_PATHSPECS", "1"),
    ("GIT_NOGLOB_PATHSPECS", "1"),
    ("GIT_ICASE_PATHSPECS", "1"),
    ("GIT_DIFF_OPTS", "-U9"),
    ("GIT_NO_REPLACE_OBJECTS", "0"),
];

fn scripts_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../scripts")
}

fn python(code: &str, args: &[&str]) -> Option<String> {
    if !scripts_dir().join("workflow_state.py").exists() {
        eprintln!("SKIP: scripts/workflow_state.py not found");
        return None;
    }
    let mut c = Command::new("python3");
    c.arg("-c")
        .arg(code)
        .args(args)
        .env("WF_SCRIPTS", scripts_dir());
    for (k, v) in INJECTED {
        c.env(k, v);
    }
    let out = match c.output() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("SKIP: python3 not runnable: {e}");
            return None;
        }
    };
    assert!(
        out.status.success(),
        "python failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8(out.stdout).unwrap())
}

fn hex(s: &[u8]) -> String {
    s.iter().map(|b| format!("{b:02x}")).collect()
}

/// One line per call: name, hex(cwd), cwd type, hex of argv items joined by
/// commas, removed keys, set pairs, stdin.
fn describe(name: &str, cmd: &GitCommand, base: &BTreeMap<String, String>) -> String {
    let env = cmd.resolve_env(base);
    let removed: Vec<String> = base
        .keys()
        .filter(|k| !env.contains_key(*k))
        .map(|k| hex(k.as_bytes()))
        .collect();
    let set: Vec<String> = env
        .iter()
        .filter(|(k, v)| base.get(*k) != Some(*v))
        .map(|(k, v)| format!("{}={}", hex(k.as_bytes()), hex(v.as_bytes())))
        .collect();
    let argv: Vec<String> = cmd.argv().iter().map(|a| hex(a.as_bytes())).collect();
    let cwd_type = match cmd.cwd_repr {
        CwdRepr::Str => "str",
        CwdRepr::Path => "Path",
    };
    format!(
        "{name}\t{}\t{cwd_type}\t{}\t{}\t{}\t{}",
        hex(cmd.cwd.to_string_lossy().as_bytes()),
        argv.join(","),
        removed.join(","),
        set.join(","),
        cmd.stdin
            .as_ref()
            .map(|s| hex(s))
            .unwrap_or_else(|| "-".into()),
    )
}

const ARGV_PY: &str = r#"
import os, sys, subprocess
from pathlib import Path
sys.path.insert(0, os.environ["WF_SCRIPTS"])
import workflow_state as w, workflow_fingerprint as fp
base = dict(os.environ)
H = lambda s: s.encode().hex() if isinstance(s, str) else s.hex()
cur = [None]
def rec(args, **kw):
    env = kw.get("env")
    e = base if env is None else env
    removed = [H(k) for k in base if k not in e]
    sets = [H(k) + "=" + H(v) for k, v in e.items() if base.get(k) != v]
    inp = kw.get("input")
    print("\t".join([cur[0], H(str(kw["cwd"])), "Path" if isinstance(kw["cwd"], Path) else "str",
        ",".join(H(a) for a in args), ",".join(removed), ",".join(sets),
        "-" if inp is None else H(inp)]))
    return subprocess.CompletedProcess(args, 0, "" if kw.get("text") else b"", "" if kw.get("text") else b"")
subprocess.run = rec
R = Path("/r")
def call(name, f):
    cur[0] = name
    try: f()
    except Exception: pass
call("hardened_run", lambda: w._hardened_run(["rev-parse", "HEAD"], R))
call("hardened_run_bytes", lambda: w._hardened_run_bytes(["cat-file", "blob", "x"], R))
call("git_probe", lambda: w._git_probe("/r", ["rev-parse", "--verify", "-q", "c^{commit}"]))
call("fp_run_input", lambda: fp._hash_blob_bytes(R, b"abc\xff"))
call("fp_run_plain", lambda: fp._hash_object(R, "p"))
call("fp_snapshot", lambda: fp._snapshot_commit(R, "c", "p"))
call("fp_pinned_diff", lambda: fp._pinned_git_diff(["--no-index", "x", "y"], R))
call("state_run_env", lambda: w._run(["git", "status"], R, env={"A": "b"}))
call("state_blob_exists", lambda: w._blob_exists_at_commit(R, "c", "p"))
"#;

#[test]
fn argv_and_environment_match_python() {
    let Some(py) = python(ARGV_PY, &[]) else {
        return;
    };
    let mut base = current_env();
    for (k, v) in INJECTED {
        base.insert(k.into(), v.into());
    }
    let r = Path::new("/r");
    let fake = FakeGit::new();
    for _ in 0..16 {
        fake.push(Ok(GitOutput::ok(b"")));
    }
    let mut want: Vec<String> = Vec::new();
    let mut next =
        |name: &str, fake: &FakeGit| want.push(describe(name, fake.calls().last().unwrap(), &base));
    let _ = hardened_run(&fake, &["rev-parse", "HEAD"], r);
    next("hardened_run", &fake);
    let _ = hardened_run_bytes(&fake, &["cat-file", "blob", "x"], r);
    next("hardened_run_bytes", &fake);
    let _ = probe(&fake, r, &["rev-parse", "--verify", "-q", "c^{commit}"]);
    next("git_probe", &fake);
    let _ = run_with_input(
        &fake,
        &["git", "hash-object", "--stdin", "-t", "blob"],
        r,
        b"abc\xff",
    );
    next("fp_run_input", &fake);
    let _ = run_text(
        &fake,
        &["git", "hash-object", "--", "p"],
        r,
        GitEnv::Inherit,
    );
    next("fp_run_plain", &fake);
    let _ = run_text(
        &fake,
        &["git", "--literal-pathspecs", "ls-tree", "c", "--", "p"],
        r,
        GitEnv::LiteralPathspec,
    );
    next("fp_snapshot", &fake);
    let _ = pinned_git_diff(&fake, &["--no-index", "x", "y"], r, ("a/", "b/"));
    next("fp_pinned_diff", &fake);
    // `_run(..., env={"A": "b"})` replaces the whole environment in Python;
    // the seam has no such pattern (no call site outside tests uses it), so
    // that line is compared on argv only.
    let _ = run_text(&fake, &["git", "status"], r, GitEnv::Inherit);
    next("state_run_env", &fake);
    let _ = run_unchecked(
        &fake,
        &["--no-replace-objects", "cat-file", "-e", "c:p"],
        r,
        GitEnv::NoReplaceObjects,
    );
    next("state_blob_exists", &fake);

    let got: Vec<&str> = py.lines().collect();
    assert_eq!(got.len(), want.len(), "python lines:\n{py}");
    for (g, w) in got.iter().zip(&want) {
        if g.starts_with("state_run_env") {
            let gf: Vec<&str> = g.split('\t').collect();
            let wf: Vec<&str> = w.split('\t').collect();
            assert_eq!(gf[..4], wf[..4], "state_run_env argv");
            continue;
        }
        assert_eq!(g, w);
    }
}

const ERRORS_PY: &str = r#"
import os, sys, subprocess
from pathlib import Path
sys.path.insert(0, os.environ["WF_SCRIPTS"])
import workflow_state as w, workflow_fingerprint as fp
repo, blob, missing = sys.argv[1], sys.argv[2], sys.argv[3]
def call(name, f):
    try:
        r = f()
        print(name, "OK", sep="\t")
    except Exception as e:
        print(name, type(e).__name__, str(e).encode().hex(), sep="\t")
call("hardened_fail", lambda: w._hardened_run(["rev-parse", "--verify", "nope"], Path(repo)))
call("hardened_bytes_fail", lambda: w._hardened_run_bytes(["rev-parse", "--verify", "nope"], Path(repo)))
call("hardened_decode", lambda: w._hardened_run(["cat-file", "blob", blob], Path(repo)))
call("hardened_bytes_ok", lambda: w._hardened_run_bytes(["cat-file", "blob", blob], Path(repo)))
call("hardened_missing_cwd", lambda: w._hardened_run(["status"], Path(missing)))
call("probe_missing_cwd", lambda: w._git_probe(missing, ["status"]))
call("fp_run_fail", lambda: fp._run(["git", "cat-file", "blob", "0" * 40], Path(repo)))
call("fp_run_decode", lambda: fp._run(["git", "cat-file", "blob", blob], Path(repo)))
call("fp_input_decode", lambda: fp._run(["git", "hash-object", "--stdin", "-t", "blob"], Path(repo), input_bytes=b"x"))
call("fp_pinned_fail", lambda: fp._pinned_git_diff(["--bogus-option"], Path(repo)))
for hexed in sys.argv[4:]:
    try: bytes.fromhex(hexed).decode()
    except UnicodeDecodeError as e: print("utf8", hexed, str(e).encode().hex(), sep="\t")
    else: print("utf8", hexed, "OK", sep="\t")
"#;

#[test]
fn error_classes_and_texts_match_python() {
    let repo = SystemTempRoot.make_dir("wf-core-eq-").unwrap();
    let g = |args: &[&str]| {
        let o = probe(&SystemGit, &repo, args).unwrap();
        assert_eq!(o.status, 0);
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    g(&["init", "-q"]);
    std::fs::write(repo.join("bad"), b"ok \xff\xfe bytes\r\nmore").unwrap();
    let blob = g(&["hash-object", "-w", "bad"]);
    let repo_s = repo.to_str().unwrap();
    let missing = "/definitely/not/here";
    let samples: [&[u8]; 14] = [
        b"\xff",
        b"\x80",
        b"\xc0\x80",
        b"\xe2\x82",
        b"\xe2\x82A",
        b"\xe2A",
        b"\xf0\x80\x80\x80",
        b"\xed\xa0\x80",
        b"\xf5\x80\x80\x80",
        b"ab\xc3",
        b"\xf4\x90\x80\x80",
        b"ok",
        b"\xf0\x9f\x98",
        b"x\xe2\x82\xacy\xe2",
    ];
    let hexes: Vec<String> = samples.iter().map(|s| hex(s)).collect();
    let mut args = vec![repo_s, blob.as_str(), missing];
    args.extend(hexes.iter().map(String::as_str));
    let Some(py) = python(ERRORS_PY, &args) else {
        std::fs::remove_dir_all(&repo).unwrap();
        return;
    };
    let line = |name: &str, r: Result<(), GitError>| match r {
        Ok(()) => format!("{name}\tOK"),
        Err(e) => format!(
            "{name}\t{}\t{}",
            e.class_name(),
            hex(e.to_string().as_bytes())
        ),
    };
    let r = repo.as_path();
    let m = Path::new(missing);
    let mut want = vec![
        line(
            "hardened_fail",
            hardened_run(&SystemGit, &["rev-parse", "--verify", "nope"], r).map(drop),
        ),
        line(
            "hardened_bytes_fail",
            hardened_run_bytes(&SystemGit, &["rev-parse", "--verify", "nope"], r).map(drop),
        ),
        line(
            "hardened_decode",
            hardened_run(&SystemGit, &["cat-file", "blob", &blob], r).map(drop),
        ),
        line(
            "hardened_bytes_ok",
            hardened_run_bytes(&SystemGit, &["cat-file", "blob", &blob], r).map(drop),
        ),
        line(
            "hardened_missing_cwd",
            hardened_run(&SystemGit, &["status"], m).map(drop),
        ),
        line(
            "probe_missing_cwd",
            probe(&SystemGit, m, &["status"]).map(drop),
        ),
        line(
            "fp_run_fail",
            run_text(
                &SystemGit,
                &["git", "cat-file", "blob", &"0".repeat(40)],
                r,
                GitEnv::Inherit,
            )
            .map(drop),
        ),
        line(
            "fp_run_decode",
            run_text(
                &SystemGit,
                &["git", "cat-file", "blob", &blob],
                r,
                GitEnv::Inherit,
            )
            .map(drop),
        ),
        line(
            "fp_input_decode",
            run_with_input(
                &SystemGit,
                &["git", "hash-object", "--stdin", "-t", "blob"],
                r,
                b"x",
            )
            .map(drop),
        ),
    ];
    // `_pinned_git_diff` raises RuntimeError whose text embeds git's own stderr.
    want.push(line(
        "fp_pinned_fail",
        pinned_git_diff(&SystemGit, &["--bogus-option"], r, ("a/", "b/")).map(drop),
    ));
    for (s, h) in samples.iter().zip(&hexes) {
        want.push(match decode_utf8_strict(s) {
            Ok(_) => format!("utf8\t{h}\tOK"),
            Err(e) => format!("utf8\t{h}\t{}", hex(e.to_string().as_bytes())),
        });
    }
    std::fs::remove_dir_all(&repo).unwrap();
    let got: Vec<&str> = py.lines().collect();
    assert_eq!(got.len(), want.len(), "python lines:\n{py}");
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g, w);
    }
}
