//! Helpers shared by the differential tests: finding the reference interpreter
//! and running `tools/oracle.py`.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// A skip, or a failure when CI is "true": a gated test must not pass silently there.
pub fn skip(reason: &str) {
    assert!(
        std::env::var("CI").as_deref() != Ok("true"),
        "CI is true but: {reason}"
    );
    eprintln!("SKIP: {reason}");
}

/// True when `python3` is CPython 3.14 with Unicode 16.0.0 (the reference).
pub fn reference_python() -> bool {
    Command::new("python3")
        .args([
            "-I",
            "-c",
            "import sys, unicodedata; sys.exit(sys.version_info[:2] != (3, 14) \
             or unicodedata.unidata_version != '16.0.0')",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The crate directory.
pub fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Run `python3 -I <script> <args>` and return its stdout; panics on failure.
pub fn run_python(script: &Path, args: &[&str]) -> Vec<u8> {
    let out = Command::new("python3")
        .arg("-I")
        .arg(script)
        .args(args)
        .output()
        .expect("python3 runs");
    assert!(
        out.status.success(),
        "{} failed: {}",
        script.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

/// One oracle record: a name, a source and the expected text.
pub struct Case {
    pub name: String,
    pub source: String,
    pub expected: String,
}

/// Parse the `#case` records `tools/oracle.py` writes.
pub fn parse_cases(data: &[u8]) -> Vec<Case> {
    let mut out = Vec::new();
    let mut i = 0;
    let line = |i: &mut usize| -> String {
        let start = *i;
        while data[*i] != b'\n' {
            *i += 1;
        }
        let s = String::from_utf8(data[start..*i].to_vec()).expect("utf-8 header");
        *i += 1;
        s
    };
    while i < data.len() {
        let head = line(&mut i);
        let name = head
            .strip_prefix("#case ")
            .expect("#case header")
            .to_owned();
        let sizes = line(&mut i);
        let (a, b) = sizes.split_once(' ').expect("two sizes");
        let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
        let source = String::from_utf8(data[i..i + a].to_vec()).expect("utf-8 source");
        i += a;
        let expected = String::from_utf8(data[i..i + b].to_vec()).expect("utf-8 expected");
        i += b;
        out.push(Case {
            name,
            source,
            expected,
        });
    }
    out
}

/// Lowercase hex of bytes.
pub fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// True when the full corpus was asked for (`PYAST_FULL=1`).
pub fn full() -> bool {
    std::env::var("PYAST_FULL").as_deref() == Ok("1")
}
