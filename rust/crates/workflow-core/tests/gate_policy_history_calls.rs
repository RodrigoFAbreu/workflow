//! Slice GP-2: the git calls of the history half of `workflow_gate_policy` (argv, stdin and
//! order), compared with the live Python (`scripts/workflow_gate_policy.py` with
//! `subprocess.run` recorded) over one sequence of calls that shares the module caches: two
//! `effective_policy` calls (the second one all cache hits), `verify_check`,
//! `assert_gate_policy_fields_unchanged_or_tightened`, `clear_caches()` and the calls again.
//! The same git sequence means every cache hit and miss is the Python's. A second test checks
//! that a cold, a warm and a cleared cache give the same answers. Skipped, loudly, when
//! `python3` or the Python source is absent. The Python is the frozen `scripts/` (the parity
//! oracle, `tests/frozen/mod.rs`).

mod frozen;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde_json::{json, Value};
use workflow_core::gate_policy_history::{self as h, Gp, GpCache};
use workflow_core::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};

/// A scratch directory removed on drop, a failed assertion included.
struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wc-gp2-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TestDir(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs every command against the real git and writes down its arguments and stdin.
struct Recording {
    inner: SystemGit,
    calls: Mutex<Vec<Value>>,
}

impl GitRunner for Recording {
    fn run(&self, cmd: &GitCommand) -> Result<GitOutput, RunFailure> {
        self.calls.lock().unwrap().push(json!([
            cmd.args,
            cmd.stdin
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
        ]));
        self.inner.run(cmd)
    }
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const POLICY: &str = "docs/ai-workflow/GATE_POLICY.json";

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn commit(dir: &Path, msg: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
}

/// The records the Python builds, read from the Python itself.
fn records() -> Option<Value> {
    let code = r#"
import json, sys
sys.path.insert(0, sys.argv[1])
import workflow_gate_policy as g
human = json.loads(json.dumps(g.DEFAULT_POLICY)); human["human_approval"] = True
tech = json.loads(json.dumps(g.DEFAULT_POLICY)); tech["gates"]["technical_approval"]["human"] = True
def adoption(p, history):
    d = g.policy_digest(p)
    return {"sha256": d, "adopted_at": "t", "confirmation": "gate_policy " + d[:12], "policy": p, "history": history}
def floor(p):
    r = g.resolve_policy(p)
    return {"policy": r, "digest": g.policy_digest(r), "recorded_at": "t", "observed": []}
a1 = adoption(human, [])
a2 = adoption(tech, [a1["sha256"]])
print(json.dumps({"a1": a1, "a2": a2, "f1": floor(human), "f2": floor(tech), "human": human, "tech": tech}))
"#;
    let scripts = frozen::scripts()?;
    let out = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", code])
        .arg(&scripts)
        .output()
        .ok()?;
    assert!(out.status.success(), "{out:?}");
    Some(serde_json::from_slice(&out.stdout).unwrap())
}

/// A history with an introducing adoption, a chained one with its trailer, a side branch merged
/// back with the adoption it brought, several committed policy files and a working-tree one.
fn fixture(dir: &Path, r: &Value) {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "T"]);
    git(dir, &["config", "user.email", "t@example.com"]);
    let state = |a: &Value, f: &Value| {
        serde_json::to_string_pretty(&json!({"gate_policy_adoption": a, "gate_policy_floor": f}))
            .unwrap()
    };
    write(dir, STATE, "{}");
    write(dir, POLICY, &r["human"].to_string());
    commit(dir, "base");
    write(dir, STATE, &state(&r["a1"], &r["f1"]));
    commit(dir, "adopt\n\nWorkflow-Gate-Policy-Adoption: x");
    git(dir, &["checkout", "-q", "-b", "side"]);
    write(dir, STATE, &state(&r["a2"], &r["f2"]));
    let trailer = format!(
        "adopt 2\n\nWorkflow-Gate-Policy-Adoption: {}",
        r["a2"]["sha256"].as_str().unwrap()
    );
    commit(dir, &trailer);
    git(dir, &["checkout", "-q", "main"]);
    write(dir, POLICY, &r["tech"].to_string());
    commit(dir, "policy");
    git(dir, &["merge", "-q", "--no-ff", "--no-edit", "side"]);
    write(dir, POLICY, "{broken");
    commit(dir, "broken policy");
    write(dir, POLICY, &r["human"].to_string());
}

const SEQUENCE: &str = r#"
import json, subprocess, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import workflow_gate_policy as g
calls = []
real = subprocess.run
def run(argv, **kw):
    data = kw.get("input")
    calls.append([argv[1:], None if data is None else data.decode("utf-8", "replace")])
    return real(argv, **kw)
subprocess.run = run
root = Path(sys.argv[2])
out = []
def step(name, f):
    try:
        out.append([name, f()])
    except Exception as exc:
        out.append([name, "%s: %s" % (type(exc).__name__, exc)])
    out.append(["calls", calls[:]])
    calls.clear()
for _ in range(2):
    step("effective", lambda: g.effective_policy(root, {}))
    step("effective-again", lambda: g.effective_policy(root, None, ignore_file=True))
    step("verify", lambda: list(g.verify_check(root, {})))
    step("assert", lambda: g.assert_gate_policy_fields_unchanged_or_tightened(root, "HEAD"))
    step("assert-side", lambda: g.assert_gate_policy_fields_unchanged_or_tightened(root, "side"))
    step("record", lambda: g.record_gate_policy_floor(root, {}, "now"))
    step("differs", lambda: g.working_file_differs_from_head(root))
    step("lowering-head", lambda: g.gate_lowering_event(root, None, "side"))
    g.clear_caches()
print(json.dumps(out))
"#;

fn rust_sequence(root: &Path) -> Value {
    let rec = Recording {
        inner: SystemGit::default(),
        calls: Mutex::new(Vec::new()),
    };
    let cache = GpCache::new();
    let cx = Gp::new(&rec, &cache);
    let mut out = Vec::new();
    let mut step = |name: &str, r: Result<Value, workflow_core::wferr::Error>| {
        let v = match r {
            Ok(v) => v,
            Err(e) => Value::String(format!("{}: {}", e.class_name(), e.message())),
        };
        out.push(json!([name, v]));
        out.push(json!([
            "calls",
            std::mem::take(&mut *rec.calls.lock().unwrap())
        ]));
    };
    let head = Value::String("HEAD".into());
    let side = Value::String("side".into());
    for _ in 0..2 {
        step(
            "effective",
            h::effective_policy(cx, root, &json!({}), false),
        );
        step(
            "effective-again",
            h::effective_policy(cx, root, &Value::Null, true),
        );
        step(
            "verify",
            h::verify_check(cx, root, &json!({})).map(|(s, d)| json!([s, d])),
        );
        step(
            "assert",
            h::assert_gate_policy_fields_unchanged_or_tightened(cx, root, &head)
                .map(|()| Value::Null),
        );
        step(
            "assert-side",
            h::assert_gate_policy_fields_unchanged_or_tightened(cx, root, &side)
                .map(|()| Value::Null),
        );
        step(
            "record",
            h::record_gate_policy_floor(cx, root, &json!({}), &json!("now"))
                .map(|r| r.unwrap_or_else(|| json!({}))),
        );
        step(
            "differs",
            h::working_file_differs_from_head(cx, root).map(Value::Bool),
        );
        step("lowering-head", h::gate_lowering_event(cx, root, &side));
        cache.clear();
    }
    Value::Array(out)
}

#[test]
fn the_git_calls_and_the_cache_hits_are_the_python_ones() {
    let Some(scripts) = frozen::scripts() else {
        return;
    };
    if !scripts.join("workflow_gate_policy.py").exists() {
        eprintln!(
            "SKIP: workflow_gate_policy.py not found in {}",
            scripts.display()
        );
        return;
    }
    let Some(r) = records() else {
        eprintln!("SKIP: python3 not runnable");
        return;
    };
    let dir = TestDir::new("calls");
    fixture(&dir.0, &r);
    let py = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", SEQUENCE])
        .arg(&scripts)
        .arg(&dir.0)
        .output()
        .unwrap();
    assert!(py.status.success(), "{py:?}");
    let py: Value = serde_json::from_slice(&py.stdout).unwrap();
    let rs = rust_sequence(&dir.0);
    let (py, rs) = (py.as_array().unwrap(), rs.as_array().unwrap());
    assert_eq!(py.len(), rs.len());
    for (p, r) in py.iter().zip(rs) {
        assert_eq!(p, r);
    }
    // The sequence did real work: a full report, many git calls on a cold cache, a refusal.
    assert!(py[0][1]["source"].is_string(), "{}", py[0][1]);
    assert!(py[1][1].as_array().unwrap().len() > 10);
    // The sequence exercised the caches: the second effective policy ran only `head_commit`.
    let again = &py[3][1];
    assert!(again
        .as_array()
        .unwrap()
        .iter()
        .all(|c| c[0][0] == "rev-parse" || c[0][0] == "merge-base"));
}

/// One public call, its answer printed.
type Probe<'r> = Box<dyn Fn(Gp<'_>) -> String + 'r>;

#[test]
fn a_cold_a_warm_and_a_cleared_cache_answer_the_same() {
    let Some(r) = records() else {
        eprintln!("SKIP: python3 not runnable");
        return;
    };
    let dir = TestDir::new("warm");
    fixture(&dir.0, &r);
    let git = SystemGit::default();
    let root = dir.0.as_path();
    let calls: Vec<(&str, Probe)> = vec![
        (
            "effective",
            Box::new(|cx| format!("{:?}", h::effective_policy(cx, root, &json!({}), false))),
        ),
        (
            "verify",
            Box::new(|cx| format!("{:?}", h::verify_check(cx, root, &Value::Null))),
        ),
        (
            "provenance",
            Box::new(|cx| {
                format!(
                    "{:?}",
                    h::verify_gate_policy_provenance(cx, root, &Value::Null)
                )
            }),
        ),
        (
            "cause",
            Box::new(|cx| format!("{:?}", h::adoption_merge_cause(cx, root, &Value::Null))),
        ),
        (
            "assert",
            Box::new(|cx| {
                format!(
                    "{:?}",
                    h::assert_gate_policy_fields_unchanged_or_tightened(cx, root, &json!("side"))
                )
            }),
        ),
        (
            "record",
            Box::new(|cx| {
                format!(
                    "{:?}",
                    h::record_gate_policy_floor(cx, root, &json!({}), &json!(1))
                )
            }),
        ),
    ];
    for (name, f) in &calls {
        let cold = GpCache::new();
        let first = f(Gp::new(&git, &cold));
        assert_eq!(first, f(Gp::new(&git, &cold)), "{name}: warm");
        cold.clear();
        assert_eq!(cold.sizes(), (0, 0, 0));
        assert_eq!(first, f(Gp::new(&git, &cold)), "{name}: cleared");
        // A cache warmed by every other call first.
        let shared = GpCache::new();
        for (_, g) in &calls {
            g(Gp::new(&git, &shared));
        }
        assert_eq!(first, f(Gp::new(&git, &shared)), "{name}: shared");
    }
}

const ORDERED: &str = r#"
import json, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import workflow_gate_policy as g
root = Path(sys.argv[2])
out = {
    "record": g.record_gate_policy_floor(root, {"schema_version": 1, "work_items": {}}, "now"),
    "effective": g.effective_policy(root, {}),
    "effective_ignore": g.effective_policy(root, None, ignore_file=True),
    "provenance": g.verify_gate_policy_provenance(root),
    "lowering": g.gate_lowering_event(root),
    "cause": g.adoption_merge_cause(root),
    "file": g.read_policy_file(root),
}
# `_serialize_state`: indent 2, insertion order, ensure_ascii=False.
print(json.dumps(out, indent=2, ensure_ascii=False))
"#;

/// Every dict the slice builds keeps the Python's insertion order: the floor record is written
/// into `WORKFLOW_STATE.json` as built (`_serialize_state` does not sort keys), and the reports
/// are printed by callers. Compared byte for byte with the live Python on a passing and on a
/// failing provenance.
#[test]
fn every_built_dict_keeps_the_python_key_order() {
    let Some(scripts) = frozen::scripts() else {
        return;
    };
    let Some(r) = records() else {
        eprintln!("SKIP: python3 not runnable");
        return;
    };
    let dir = TestDir::new("order");
    fixture(&dir.0, &r);
    let failing = TestDir::new("order-failing");
    fixture(&failing.0, &r);
    write(&failing.0, STATE, "{}");
    commit(&failing.0, "the adoption removed");
    for root in [&dir.0, &failing.0] {
        let py = Command::new("python3")
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .args(["-c", ORDERED])
            .arg(&scripts)
            .arg(root)
            .output()
            .unwrap();
        assert!(py.status.success(), "{py:?}");
        let git = SystemGit::default();
        let cache = GpCache::new();
        let cx = Gp::new(&git, &cache);
        let state = json!({"schema_version": 1, "work_items": {}});
        let record = h::record_gate_policy_floor(cx, root, &state, &json!("now"))
            .unwrap()
            .unwrap_or(state);
        let mut out = serde_json::Map::new();
        out.insert("record".into(), record);
        out.insert(
            "effective".into(),
            h::effective_policy(cx, root, &json!({}), false).unwrap(),
        );
        out.insert(
            "effective_ignore".into(),
            h::effective_policy(cx, root, &Value::Null, true).unwrap(),
        );
        out.insert(
            "provenance".into(),
            h::verify_gate_policy_provenance(cx, root, &Value::Null).unwrap(),
        );
        out.insert(
            "lowering".into(),
            h::gate_lowering_event(cx, root, &Value::Null).unwrap(),
        );
        out.insert(
            "cause".into(),
            h::adoption_merge_cause(cx, root, &Value::Null).unwrap(),
        );
        out.insert("file".into(), h::read_policy_file(root).unwrap());
        let rs = workflow_core::json::canonical_state_bytes(&Value::Object(out)).unwrap();
        assert_eq!(
            String::from_utf8(rs).unwrap(),
            String::from_utf8(py.stdout).unwrap()
        );
    }
}

/// The floor record `record_gate_policy_floor` writes: `{policy, digest, recorded_at, observed}`
/// in that order, as `_serialize_state` writes it.
#[test]
fn the_new_floor_record_is_written_in_the_python_key_order() {
    let Some(r) = records() else {
        eprintln!("SKIP: python3 not runnable");
        return;
    };
    let dir = TestDir::new("floor-order");
    fixture(&dir.0, &r);
    let git = SystemGit::default();
    let cache = GpCache::new();
    let state = json!({"schema_version": 1});
    let new = h::record_gate_policy_floor(Gp::new(&git, &cache), &dir.0, &state, &json!("now"))
        .unwrap()
        .expect("the working-tree file is stricter than the committed floor");
    let keys: Vec<&str> = new["gate_policy_floor"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(keys, ["policy", "digest", "recorded_at", "observed"]);
    let top: Vec<&str> = new
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(top, ["schema_version", "gate_policy_floor"]);
}
