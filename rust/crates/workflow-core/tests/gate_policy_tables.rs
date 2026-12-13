//! Port slice GP-1: `src/gate_policy_constants.rs` against the frozen Python
//! (`scripts/workflow_gate_policy.py`). Skipped with a message when the Python source
//! or `python3` is absent.

mod frozen;

use std::path::PathBuf;
use std::process::Command;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

fn generate(arg: &str) -> Option<(bool, Vec<u8>)> {
    let root = repo();
    let scripts = frozen::scripts()?;
    if !scripts.join("workflow_gate_policy.py").exists() {
        eprintln!(
            "skipped: workflow_gate_policy.py not found in {}",
            scripts.display()
        );
        return None;
    }
    match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root.join("rust/codegen/gen_workflow_gate_policy_tables.py"))
        .arg(arg)
        .output()
    {
        Ok(o) => Some((o.status.success(), o.stdout)),
        Err(e) => {
            eprintln!("skipped: python3 not runnable: {e}");
            None
        }
    }
}

#[test]
fn constants_are_the_generated_ones() {
    let Some((ok, out)) = generate("--print") else {
        return;
    };
    assert!(ok);
    let committed = std::fs::read(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/gate_policy_constants.rs"),
    )
    .unwrap();
    assert!(
        out == committed,
        "gate_policy_constants.rs is stale: rerun gen_workflow_gate_policy_tables.py --write"
    );
}

#[test]
fn constants_equal_the_live_module() {
    let Some((ok, out)) = generate("--verify") else {
        return;
    };
    assert!(ok, "{}", String::from_utf8_lossy(&out));
}
