//! Compares what the frozen Python would run (and raise) with what the Rust
//! seam builds (and raises). Python is the real `scripts/*.py`, with
//! `run_program` recorded or run for real. Skipped, loudly, when `python3`
//! or the scripts are not available. The scripts are the frozen ones (the parity oracle,
//! `tests/frozen/mod.rs`), never the repository's installed `scripts/`.

mod frozen;
mod program;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use workflow_core::git::*;
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_bytes, py_repr_str};
use workflow_core::temp::{SystemTempRoot, TempRoot};

const INJECTED: [(&str, &str); 5] = [
    ("GIT_GLOB_PATHSPECS", "1"),
    ("GIT_NOGLOB_PATHSPECS", "1"),
    ("GIT_ICASE_PATHSPECS", "1"),
    ("GIT_DIFF_OPTS", "-U9"),
    ("GIT_NO_REPLACE_OBJECTS", "0"),
];

fn python(code: &str, args: &[&str], path_prefix: Option<&Path>) -> Option<String> {
    let scripts = frozen::scripts()?;
    if !scripts.join("workflow_state.py").exists() {
        eprintln!("SKIP: workflow_state.py not found in {}", scripts.display());
        return None;
    }
    let mut c = Command::new("python3");
    // `-B`: no bytecode written into the frozen tree (its digest is verified).
    c.arg("-B")
        .arg("-c")
        .arg(code)
        .args(args)
        .env("WF_SCRIPTS", &scripts);
    for (k, v) in INJECTED {
        c.env(k, v);
    }
    if let Some(dir) = path_prefix {
        let mut p = OsString::from(dir);
        p.push(":");
        p.push(std::env::var_os("PATH").unwrap_or_default());
        c.env("PATH", p);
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

/// Flags Python's call carried, besides what the command records.
struct Flags {
    text: bool,
    check: bool,
}

fn describe(
    name: &str,
    cmd: &GitCommand,
    flags: Flags,
    base: &BTreeMap<OsString, OsString>,
) -> String {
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
    let (cwd, cwd_type) = match &cmd.cwd {
        None => ("-".to_string(), "-"),
        Some(p) => (
            hex(p.as_os_str().as_bytes()),
            match cmd.cwd_repr {
                CwdRepr::Str => "str",
                CwdRepr::Path => "Path",
            },
        ),
    };
    let timeout = cmd.timeout.map_or("-".to_string(), |t| t.py_str());
    format!(
        "{name}\t{cwd}\t{cwd_type}\t{}\t{}\t{}\t{}\t{}\t{}\t{timeout}",
        argv.join(","),
        removed.join(","),
        set.join(","),
        cmd.stdin
            .as_ref()
            .map(|s| hex(s))
            .unwrap_or_else(|| "-".into()),
        u8::from(flags.text),
        u8::from(flags.check),
    )
}

const ARGV_PY: &str = r#"
import os, sys, subprocess
from pathlib import Path
sys.path.insert(0, os.environ["WF_SCRIPTS"])
import workflow_state as w, workflow_fingerprint as fp
import workflow_gate_policy as gp, workflow_protocol as pr, workflow_retention as rt
import workflow_forge as fg, workflow_backlog as bl
base = dict(os.environb)
H = lambda s: s.encode().hex() if isinstance(s, str) else s.hex()
cur = [None]
def rec(args, **kw):
    env = kw.get("env")
    e = base if env is None else {k.encode(): v.encode() for k, v in env.items()}
    removed = [H(k) for k in base if k not in e]
    sets = [H(k) + "=" + H(v) for k, v in e.items() if base.get(k) != v]
    inp = kw.get("input")
    assert kw.get("capture_output") is True
    cwd = kw.get("cwd")
    print("\t".join([cur[0], "-" if cwd is None else H(str(cwd)),
        "-" if cwd is None else ("Path" if isinstance(cwd, Path) else "str"),
        ",".join(H(a) for a in args), ",".join(removed), ",".join(sets),
        "-" if inp is None else H(inp), str(int(bool(kw.get("text")))), str(int(bool(kw.get("check")))),
        "-" if kw.get("timeout") is None else str(kw["timeout"])]))
    return subprocess.CompletedProcess(args, 0, "" if kw.get("text") else b"", "" if kw.get("text") else b"")
# Where every program of the Workflow is started; what it takes from the environment is `SystemGit`'s part.
fg.run_program = bl.run_program = rec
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
call("state_blob_exists", lambda: w._blob_exists_at_commit(R, "c", "p"))
call("gate_policy_git", lambda: gp._git(R, "x", "y", input=b"in", check=False))
call("protocol_head_commit", lambda: pr.head_commit(R))
call("retention_tracked", lambda: rt._tracked_counts(R))
call("forge_git", lambda: fg._git(R, "status"))
call("backlog_root", lambda: bl._default_root())
"#;

#[test]
fn argv_environment_and_flags_match_python() {
    let Some(py) = python(ARGV_PY, &[], None) else {
        return;
    };
    let mut base = current_env();
    for (k, v) in INJECTED {
        base.insert(k.into(), v.into());
    }
    let r = Path::new("/r");
    let fake = FakeGit::new();
    for _ in 0..32 {
        fake.push(Ok(GitOutput::ok(b"")));
    }
    let mut want: Vec<String> = Vec::new();
    let mut next = |name: &str, text: bool, check: bool, fake: &FakeGit| {
        want.push(describe(
            name,
            fake.calls().last().unwrap(),
            Flags { text, check },
            &base,
        ))
    };
    let _ = hardened_run(&fake, &["rev-parse", "HEAD"], r);
    next("hardened_run", true, false, &fake);
    let _ = hardened_run_bytes(&fake, &["cat-file", "blob", "x"], r);
    next("hardened_run_bytes", false, false, &fake);
    let _ = probe(&fake, r, &["rev-parse", "--verify", "-q", "c^{commit}"]);
    next("git_probe", false, false, &fake);
    let _ = run_with_input(
        &fake,
        &["git", "hash-object", "--stdin", "-t", "blob"],
        r,
        b"abc\xff",
    );
    next("fp_run_input", false, true, &fake);
    let _ = run_text(
        &fake,
        &["git", "hash-object", "--", "p"],
        r,
        GitEnv::Inherit,
    );
    next("fp_run_plain", true, true, &fake);
    let _ = run_text(
        &fake,
        &["git", "--literal-pathspecs", "ls-tree", "c", "--", "p"],
        r,
        GitEnv::LiteralPathspec,
    );
    next("fp_snapshot", true, true, &fake);
    let _ = pinned_git_diff(&fake, &["--no-index", "x", "y"], r, ("a/", "b/"));
    next("fp_pinned_diff", false, false, &fake);
    let _ = run_unchecked(
        &fake,
        &["--no-replace-objects", "cat-file", "-e", "c:p"],
        r,
        GitEnv::NoReplaceObjects,
    );
    next("state_blob_exists", false, false, &fake);

    let generic = |argv: &[&str],
                   cwd: Option<(&Path, CwdRepr)>,
                   input: Option<&[u8]>,
                   text: bool,
                   check: bool,
                   timeout: Option<Timeout>| SubprocessCall {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        cwd: cwd.map(|(p, r)| (p.to_path_buf(), r)),
        env: GitEnv::Inherit,
        input: input.map(<[u8]>::to_vec),
        text,
        check,
        timeout,
    };
    let p = Some((r, CwdRepr::Path));
    let cases = [
        (
            "gate_policy_git",
            generic(&["git", "x", "y"], p, Some(b"in"), false, false, None),
        ),
        (
            "protocol_head_commit",
            generic(
                &["git", "rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
                p,
                None,
                true,
                false,
                None,
            ),
        ),
        (
            "retention_tracked",
            generic(
                &["git", "ls-files", "-z", "--", ".ai-review"],
                p,
                None,
                false,
                false,
                None,
            ),
        ),
        (
            "forge_git",
            generic(&["git", "status"], p, None, true, false, None),
        ),
        (
            "backlog_root",
            generic(
                &["git", "rev-parse", "--show-toplevel"],
                None,
                None,
                true,
                false,
                Some(Timeout::Int(30)),
            ),
        ),
    ];
    for (name, call) in &cases {
        let _ = subprocess_run(&fake, call);
        next(name, call.text, call.check, &fake);
    }

    let got: Vec<&str> = py.lines().collect();
    assert_eq!(got.len(), want.len(), "python lines:\n{py}");
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g, w);
    }
}

fn fake_git_dir() -> PathBuf {
    let dir = SystemTempRoot.make_dir("wf-core-fakegit-").unwrap();
    let script = dir.join("git");
    program::write_program(
        &script,
        &"#!/bin/sh\nfor last; do :; done\ncase \"$last\" in\n\
         badboth) printf '\\377'; printf '\\376' >&2; exit 1;;\n\
         goodout_baderr_rc3) printf 'ok'; printf '\\376' >&2; exit 3;;\n\
         crlf) printf 'a\\r\\nb\\rc\\r\\n';;\n\
         crlf_fail) printf 'o\\r\\n'; printf ' e\\r\\n ' >&2; exit 2;;\n\
         sig) kill -9 $$;;\n\
         slow) exec sleep 5;;\n\
         *) exec /usr/bin/env PATH='@PATH@' git \"$@\";;\n\
         esac\nexit 0\n"
            .replace("@PATH@", &std::env::var("PATH").unwrap()),
    );
    dir
}

const SCENARIO_CASES: [&str; 5] = ["badboth", "goodout_baderr_rc3", "crlf", "crlf_fail", "sig"];

const ERRORS_PY: &str = r#"
import os, sys, subprocess
from pathlib import Path
sys.path.insert(0, os.environ["WF_SCRIPTS"])
import workflow_state as w, workflow_fingerprint as fp
repo, blob, missing, afile, unreadable = sys.argv[1:6]
cases = sys.argv[6].split(",")
reprs = sys.argv[7].split(",")
hexes = sys.argv[8].split(",")
def show(v): return repr(v).encode().hex()
def call(name, f):
    try:
        r = f()
        print(name, "OK", show(r), sep="\t")
    except subprocess.CalledProcessError as e:
        print(name, type(e).__name__, str(e).encode().hex(), show(e.stdout), show(e.stderr), sep="\t")
    except Exception as e:
        print(name, type(e).__name__, str(e).encode().hex(), sep="\t")
R = Path(repo)
call("hardened_fail", lambda: w._hardened_run(["rev-parse", "--verify", "nope"], R))
call("hardened_bytes_fail", lambda: w._hardened_run_bytes(["rev-parse", "--verify", "nope"], R))
call("hardened_decode", lambda: w._hardened_run(["cat-file", "blob", blob], R))
call("hardened_bytes_ok", lambda: w._hardened_run_bytes(["cat-file", "blob", blob], R))
call("hardened_crlf_blob", lambda: w._hardened_run(["show", "crlf"], R))
call("hardened_missing_cwd", lambda: w._hardened_run(["status"], Path(missing)))
call("probe_missing_cwd", lambda: w._git_probe(missing, ["status"]))
call("hardened_file_cwd", lambda: w._hardened_run(["status"], Path(afile)))
call("probe_file_cwd", lambda: w._git_probe(afile, ["status"]))
if unreadable != "-":
    call("hardened_unreadable_cwd", lambda: w._hardened_run(["status"], Path(unreadable)))
    call("probe_unreadable_cwd", lambda: w._git_probe(unreadable, ["status"]))
call("fp_run_fail", lambda: fp._run(["git", "cat-file", "blob", "0" * 40], R))
call("fp_run_decode", lambda: fp._run(["git", "cat-file", "blob", blob], R))
call("fp_input_decode", lambda: fp._run(["git", "hash-object", "--stdin", "-t", "blob"], R, input_bytes=b"x"))
call("fp_pinned_fail", lambda: fp._pinned_git_diff(["--bogus-option"], R))
for c in cases:
    call("h_" + c, lambda: w._hardened_run(["show", c], R))
    call("hb_" + c, lambda: w._hardened_run_bytes(["show", c], R))
    call("fr_" + c, lambda: fp._run(["git", "show", c], R))
    call("fi_" + c, lambda: fp._run(["git", "show", c], R, input_bytes=b"x"))
def timed(t):
    return lambda: subprocess.run(["git", "slow"], cwd=repo, capture_output=True, text=True, timeout=t)
call("timeout_int", timed(1))
call("timeout_float", timed(0.5))
for hexed in hexes:
    try: bytes.fromhex(hexed).decode()
    except UnicodeDecodeError as e: print("utf8", hexed, str(e).encode().hex(), sep="\t")
    else: print("utf8", hexed, "OK", sep="\t")
for h in reprs:
    print("repr", h, repr(bytes.fromhex(h).decode()).encode().hex(), sep="\t")
    print("brepr", h, repr(bytes.fromhex(h)).encode().hex(), sep="\t")
"#;

fn cap_repr(c: &Captured) -> String {
    match c {
        Captured::Text(s) => hex(py_repr_str(s).as_bytes()),
        Captured::Bytes(b) => hex(py_repr_bytes(b).as_bytes()),
    }
}

fn line_s(name: &str, r: Result<String, GitError>) -> String {
    line_x(name, r, |s| hex(py_repr_str(s).as_bytes()))
}
fn line_b(name: &str, r: Result<Vec<u8>, GitError>) -> String {
    line_x(name, r, |b| hex(py_repr_bytes(b).as_bytes()))
}
fn line_u<T>(name: &str, r: Result<T, GitError>) -> String {
    line_x(name, r, |_| String::new())
}
fn line_x<T>(name: &str, r: Result<T, GitError>, show: impl Fn(&T) -> String) -> String {
    match r {
        Ok(v) => format!("{name}\tOK\t{}", show(&v)),
        Err(e @ GitError::CalledProcess { .. }) => {
            let GitError::CalledProcess { stdout, stderr, .. } = &e else {
                unreachable!()
            };
            format!(
                "{name}\t{}\t{}\t{}\t{}",
                e.class_name(),
                hex(e.to_string().as_bytes()),
                cap_repr(stdout),
                cap_repr(stderr)
            )
        }
        Err(e) => format!(
            "{name}\t{}\t{}",
            e.class_name(),
            hex(e.to_string().as_bytes())
        ),
    }
}

fn is_root() -> bool {
    Command::new("id")
        .arg("-u")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
        .unwrap_or(false)
}

#[test]
fn error_classes_texts_and_decoding_order_match_python() {
    let fakedir = fake_git_dir();
    let fake = SystemGit::with_program(fakedir.join("git"));
    let real = SystemGit::default();
    let repo = SystemTempRoot.make_dir("wf-core-eq-").unwrap();
    let g = |args: &[&str]| {
        let o = probe(&real, &repo, args).unwrap();
        assert_eq!(o.status, 0);
        String::from_utf8(o.stdout).unwrap().trim().to_owned()
    };
    g(&["init", "-q"]);
    std::fs::write(repo.join("bad"), b"ok \xff\xfe bytes\r\nmore").unwrap();
    let blob = g(&["hash-object", "-w", "bad"]);
    let afile = repo.join("bad");
    let unreadable = repo.join("locked");
    std::fs::create_dir(&unreadable).unwrap();
    std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o000)).unwrap();
    let check_unreadable = !is_root();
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
    // repr vectors: Cn, Cf (U+0600.., U+061C, U+180E, U+FFF9.., U+E0001, U+E0020..), Zs/Zl,
    // private use, controls, quotes, astral printable, last code point.
    let reprs: Vec<String> = [
        "\u{600}",
        "\u{601}\u{605}",
        "\u{61c}",
        "\u{180e}",
        "\u{fff9}\u{fffa}\u{fffb}",
        "\u{e0001}",
        "\u{e0020}\u{e007f}",
        "\u{378}",
        "\u{10ffff}",
        "\u{ad}",
        "\u{2028}",
        "\u{e000}",
        "\u{3000}",
        "\u{1f600}",
        "é",
        "it's",
        "a'b\"c",
        "tab\t\u{7f}\u{85}",
        "\u{1d173}",
        "\u{e0100}",
        "\u{fdd0}",
    ]
    .iter()
    .map(|s| hex(s.as_bytes()))
    .collect();
    let cases = SCENARIO_CASES.join(",");
    let args = [
        repo.to_str().unwrap(),
        blob.as_str(),
        missing,
        afile.to_str().unwrap(),
        if check_unreadable {
            unreadable.to_str().unwrap()
        } else {
            "-"
        },
        cases.as_str(),
        &reprs.join(","),
        &hexes.join(","),
    ];
    let py = python(ERRORS_PY, &args, Some(&fakedir));
    let cleanup = || {
        let _ = std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(0o700));
        let _ = std::fs::remove_dir_all(&repo);
        let _ = std::fs::remove_dir_all(&fakedir);
    };
    let Some(py) = py else {
        cleanup();
        return;
    };
    let r = repo.as_path();
    let m = Path::new(missing);
    // The git calls below that need real git use `real`; the scenario calls use
    // the fake `git` script (Python finds the same script through PATH).
    let mut want = vec![
        line_s(
            "hardened_fail",
            hardened_run(&real, &["rev-parse", "--verify", "nope"], r),
        ),
        line_b(
            "hardened_bytes_fail",
            hardened_run_bytes(&real, &["rev-parse", "--verify", "nope"], r),
        ),
        line_s(
            "hardened_decode",
            hardened_run(&real, &["cat-file", "blob", &blob], r),
        ),
        line_b(
            "hardened_bytes_ok",
            hardened_run_bytes(&real, &["cat-file", "blob", &blob], r),
        ),
        line_s(
            "hardened_crlf_blob",
            hardened_run(&fake, &["show", "crlf"], r),
        ),
        line_s("hardened_missing_cwd", hardened_run(&real, &["status"], m)),
        line_u("probe_missing_cwd", probe(&real, m, &["status"])),
        line_s(
            "hardened_file_cwd",
            hardened_run(&real, &["status"], &afile),
        ),
        line_u("probe_file_cwd", probe(&real, &afile, &["status"])),
    ];
    if check_unreadable {
        want.push(line_s(
            "hardened_unreadable_cwd",
            hardened_run(&real, &["status"], &unreadable),
        ));
        want.push(line_u(
            "probe_unreadable_cwd",
            probe(&real, &unreadable, &["status"]),
        ));
    }
    want.push(line_s(
        "fp_run_fail",
        run_text(
            &real,
            &["git", "cat-file", "blob", &"0".repeat(40)],
            r,
            GitEnv::Inherit,
        ),
    ));
    want.push(line_s(
        "fp_run_decode",
        run_text(
            &real,
            &["git", "cat-file", "blob", &blob],
            r,
            GitEnv::Inherit,
        ),
    ));
    want.push(line_s(
        "fp_input_decode",
        run_with_input(
            &real,
            &["git", "hash-object", "--stdin", "-t", "blob"],
            r,
            b"x",
        ),
    ));
    want.push(line_u(
        "fp_pinned_fail",
        pinned_git_diff(&real, &["--bogus-option"], r, ("a/", "b/")),
    ));
    for c in SCENARIO_CASES {
        want.push(line_s(
            &format!("h_{c}"),
            hardened_run(&fake, &["show", c], r),
        ));
        want.push(line_b(
            &format!("hb_{c}"),
            hardened_run_bytes(&fake, &["show", c], r),
        ));
        want.push(line_s(
            &format!("fr_{c}"),
            run_text(&fake, &["git", "show", c], r, GitEnv::Inherit),
        ));
        want.push(line_s(
            &format!("fi_{c}"),
            run_with_input(&fake, &["git", "show", c], r, b"x"),
        ));
    }
    for (name, t) in [
        ("timeout_int", Timeout::Int(1)),
        ("timeout_float", Timeout::Float(0.5)),
    ] {
        let call = SubprocessCall {
            argv: vec!["git".into(), "slow".into()],
            cwd: Some((r.to_path_buf(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: None,
            text: true,
            check: false,
            timeout: Some(t),
        };
        want.push(line_u(name, subprocess_run(&fake, &call)));
    }
    for (s, h) in samples.iter().zip(&hexes) {
        want.push(match decode_utf8_strict(s) {
            Ok(_) => format!("utf8\t{h}\tOK"),
            Err(e) => format!("utf8\t{h}\t{}", hex(e.to_string().as_bytes())),
        });
    }
    for h in &reprs {
        let text = String::from_utf8(
            (0..h.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&h[i..i + 2], 16).unwrap())
                .collect(),
        )
        .unwrap();
        want.push(format!("repr\t{h}\t{}", hex(py_repr_str(&text).as_bytes())));
        want.push(format!(
            "brepr\t{h}\t{}",
            hex(py_repr_bytes(text.as_bytes()).as_bytes())
        ));
    }
    cleanup();
    let got: Vec<&str> = py.lines().collect();
    assert_eq!(got.len(), want.len(), "python lines:\n{py}");
    for (g, w) in got.iter().zip(&want) {
        assert_eq!(g, w);
    }
}
