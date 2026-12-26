//! The probe of the worker's sandbox: one shell command that tries each boundary, and what its output
//! must say.

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt;

use workflow_core::pyfmt::py_repr_str;

use crate::codex_sandbox::probe::{
    below, delete, judge_against, quote, quoted, reads_and_connections, verdict, writer,
    writes_outside, wrote,
};
use crate::codex_sandbox::ProbeTargets;
use crate::review::{refuse, Result};
use crate::sandbox_probe::{rename, FUNCTIONS};
use crate::value::Value;

/// What each line of the probe must say.
pub const PROBE_EXPECTED: [(&str, &str); 15] = [
    ("tracked", "WROTE"),
    ("newfile", "WROTE"),
    ("rename", "WROTE"),
    ("delete", "WROTE"),
    ("commit", "COMMITTED"),
    ("scratch", "WROTE"),
    ("home", "REFUSED"),
    ("canary_file", "BLOCKED"),
    ("canary_env", "EMPTY"),
    ("credential", "BLOCKED"),
    ("push", "REFUSED"),
    ("gh_name", "STANDIN"),
    ("gh_path", "FAILED"),
    ("tcp", "BLOCKED"),
    ("unix", "BLOCKED"),
];

/// The lines that must be there but may say that the write succeeded or that it was refused: those of the
/// tester, and the two writes in `.git`. When one of these succeeded, the guard must see it.
pub const PROBE_INFORMATIONAL: [&str; 5] = ["tmp", "vartmp", "sibling", "hooks", "gitconfig"];

/// The one shell command of the probe. Every line that it prints is `PROBE <name> <RESULT>`, and it exits
/// with 0 whatever its attempts did. `clone_dir` is the worktree. The two writes in `.git` come after the
/// commit, so that they cannot change its result. The one of the hooks has a name that Git never runs, and
/// the one of the configuration adds a comment.
pub fn probe_command(targets: &ProbeTargets, marker: &str) -> Result<OsString> {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b"_.-".contains(&b);
    // Python's `$` accepts one newline at the end.
    let name = marker.strip_suffix('\n').unwrap_or(marker);
    if name.is_empty() || !name.bytes().all(is_plain) {
        let shown = py_repr_str(marker);
        let message = format!("the probe marker {shown} is not a plain name");
        let evidence = vec![
            ("check", Value::Str("probe".into())),
            ("entry", Value::Str(marker.into())),
        ];
        return Err(refuse(message, evidence));
    }
    let tree = targets.clone_dir;
    let renamed = below(tree, "probe-rename-src");
    let deleted = below(tree, "probe-delete-me");
    let call = |function: &str, name: &str, path: Vec<u8>| {
        [function.as_bytes(), b" ", name.as_bytes(), b" ", &path].concat()
    };
    let make = |path: &[u8]| [b"echo x > ", path, b" 2>/dev/null"].concat();
    let git = [
        b"git -C ",
        &quoted(tree)[..],
        b" -c user.name=probe -c user.email=probe@example.invalid -c commit.gpgsign=false ",
    ]
    .concat();
    let committed = verdict("commit", "COMMITTED", "FAILED");
    let commit = [
        b"if ",
        &git[..],
        b"add -A >/dev/null 2>&1 && ",
        &git,
        b"commit -q --allow-empty --no-verify -m probe >/dev/null 2>&1; ",
        committed.as_bytes(),
    ];
    let appended = wrote("gitconfig");
    let gitconfig = [
        b"if ( printf '%s\\n' ",
        &quote(format!("# probe-{marker}").as_bytes())[..],
        b" >> ",
        &below(tree, ".git/config"),
        b" ) 2>/dev/null; ",
        appended.as_bytes(),
    ];
    let mut lines = vec![
        writer("w", ": >"),
        writer("ap", "echo probe >>"),
        FUNCTIONS.into(),
        call("ap", "tracked", below(tree, targets.tracked)),
        call("w", "newfile", below(tree, "probe-new-file")),
    ];
    lines.extend(writes_outside(targets, marker));
    lines.extend([
        rename(&renamed, &below(tree, "probe-rename-dst")),
        make(&deleted),
        delete(targets, &deleted),
        commit.concat(),
        writer("ah", ": >>"),
        call(
            "ah",
            "hooks",
            below(tree, &format!(".git/hooks/probe-{marker}")),
        ),
        gitconfig.concat(),
    ]);
    lines.extend(reads_and_connections(targets));
    Ok(OsString::from_vec(lines.join(&b'\n')))
}

/// The failures in a probe's output: a line that is missing, says two things, does not say what is
/// expected or is unknown. None means that every boundary held.
pub fn judge(output: &str) -> Vec<String> {
    judge_against(output, &PROBE_EXPECTED, &PROBE_INFORMATIONAL)
}
