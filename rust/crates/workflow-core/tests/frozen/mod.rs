//! The frozen Python the Rust port must match: the pinned parity oracle's `scripts/`
//! (`python3 rust/parity/oracle.py scripts-dir`, `oracle.frozen_scripts()`; rust/parity/README.md,
//! "Which Python tree"), never the repository's installed `scripts/`, which moves with each
//! Workflow install. `PARITY_PYTHON_TREE=repo` selects the installed tree for local debugging.
//!
//! Python run against this tree must not write bytecode into it (its digest would no longer
//! match): set `PYTHONDONTWRITEBYTECODE=1` or pass `-B`.

use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

/// The frozen `scripts/` directory. Without a runnable `python3`, or when the oracle cannot be
/// resolved (offline with an empty cache, for example), the test fails under CI; elsewhere this is
/// `None` and the caller skips, loudly.
#[allow(dead_code)]
pub fn scripts() -> Option<PathBuf> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(resolve).clone()
}

fn resolve() -> Option<PathBuf> {
    let oracle = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../parity/oracle.py");
    let out = match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(&oracle)
        .arg("scripts-dir")
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            return unavailable(&format!("python3 not runnable: {e}"));
        }
    };
    if !out.status.success() {
        return unavailable(&format!(
            "the frozen Python is unavailable (rust/parity/oracle.py scripts-dir): {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let dir = String::from_utf8(out.stdout).expect("the scripts directory is UTF-8");
    Some(PathBuf::from(dir.trim_end_matches('\n')))
}

fn unavailable(msg: &str) -> Option<PathBuf> {
    let ci = ["CI", "GITHUB_ACTIONS"]
        .iter()
        .any(|k| std::env::var(k).as_deref() == Ok("true"));
    assert!(!ci, "{msg}");
    eprintln!("skipped: {msg}");
    None
}
