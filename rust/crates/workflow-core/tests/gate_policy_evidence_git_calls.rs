//! Slice GP-3: the evidence half of `workflow_gate_policy` against the live Python
//! (`scripts/workflow_gate_policy.py`, the installed reference the parity harness runs). One
//! sequence of public calls on one repository: the anchor, positions, the two ingests, the
//! stored fact, the cause table, the stale-evidence table, the acceptance and technical gates
//! and the human-acceptance check. Both sides print every answer and the git calls it made
//! (`subprocess.run` recorded in the Python, a recording `GitRunner` here) as
//! `json.dumps(indent=2, ensure_ascii=False)`, and the texts must be equal byte for byte: that
//! pins the insertion order of every dict the slice builds (the parity frames sort keys) and the
//! argv of every git call, `merge-base --is-ancestor` included. Skipped, loudly, when `python3`
//! or the Python source is absent.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use serde_json::{json, Value};
use workflow_core::forge::{Forge, SystemEnviron};
use workflow_core::gate_policy_evidence_git::{self as g, ReviewGateStatusSeam};
use workflow_core::gate_policy_history::{Gp, GpCache};
use workflow_core::git::{GitCommand, GitOutput, GitRunner, RunFailure, SystemGit};
use workflow_core::pure_state::approval::approval_is_current;
use workflow_core::temp::SystemTempRoot;
use workflow_core::wferr::Error;

/// A scratch directory removed on drop, a failed assertion included.
struct TestDir(PathBuf);

impl TestDir {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("wc-gp3-{tag}-{}", std::process::id()));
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

fn wf_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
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

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn commit(dir: &Path, msg: &str) -> String {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "--allow-empty", "-m", msg]);
    git(dir, &["rev-parse", "HEAD"])
}

const ARTIFACTS: &str = r#"{
  "work_item_id": "wi",
  "schema_version": 2,
  "plan_stage": {"protected_paths": ["docs/plan.md"], "excluded_paths": {},
                 "excluded_prefixes": {"docs/ai-workflow/": "workflow"}},
  "implementation_stage": {"protected_paths": {"src/a.py": "code"},
                           "protected_prefixes": {"src/": "code"},
                           "excluded_paths": {"docs/x.md": "doc"},
                           "excluded_prefixes": {"docs/": "docs", ".ai-review/": "bundles"}}
}
"#;

/// `main`: c0, c1 (declarations), c2 (protected change), c3 (excluded change); `twin` off c1
/// with c2's tree; `ahead` off c3 with another protected change. `HEAD` is c3.
fn fixture(dir: &Path) -> Value {
    git(dir, &["init", "-q", "-b", "main"]);
    git(dir, &["config", "user.name", "T"]);
    git(dir, &["config", "user.email", "t@example.com"]);
    write(dir, "src/a.py", "a0\n");
    write(dir, "docs/x.md", "x\n");
    let c0 = commit(dir, "c0");
    write(
        dir,
        "docs/ai-workflow/registry/wi-artifacts.json",
        ARTIFACTS,
    );
    write(dir, "docs/ai-workflow/WORKFLOW_STATE.json", "{}\n");
    let c1 = commit(dir, "c1");
    git(dir, &["checkout", "-q", "-b", "twin"]);
    write(dir, "src/a.py", "a1\n");
    let t1 = commit(dir, "t1");
    git(dir, &["checkout", "-q", "main"]);
    write(dir, "src/a.py", "a1\n");
    let c2 = commit(dir, "c2");
    write(dir, "docs/x.md", "x3\n");
    let c3 = commit(dir, "c3");
    git(dir, &["checkout", "-q", "-b", "ahead"]);
    write(dir, "src/a.py", "a4\n");
    let c4 = commit(dir, "c4");
    git(dir, &["checkout", "-q", "main"]);
    write(
        dir,
        ".ai-review/wi/feedback/REVIEW_FEEDBACK.md",
        &format!("Status: APPROVE\nReviewed bundle ID: {}\n", "1".repeat(64)),
    );
    json!({"c0": c0, "c1": c1, "t1": t1, "c2": c2, "c3": c3, "c4": c4})
}

const SEQUENCE: &str = r#"
import copy, hashlib, json, subprocess, sys
from pathlib import Path
sys.path.insert(0, sys.argv[1])
import workflow_gate_policy as g
import workflow_state
sha = json.loads(sys.argv[3])
root = Path(sys.argv[2])
calls = []
real = subprocess.run
def run(argv, **kw):
    data = kw.get("input")
    calls.append([argv[1:], None if data is None else data.decode("utf-8", "replace")])
    return real(argv, **kw)
subprocess.run = run
ident = g.identity_at(root, "wi", {"base_commit": sha["c0"], "work_item_type": "process"}, sha["c2"])
calls.clear()
item = {"work_item_id": "wi", "work_item_type": "process", "base_commit": sha["c0"],
        "phase": "AWAITING_FUNCTIONAL_REVIEW", "governing_workflow_version": "2.2", "registry_path": None,
        "technical_approval": {"status": "CURRENT", "basis": "POLICY_SATISFIED",
                               "reviewed_content_commit": sha["c2"], "approved_review_content_id": ident,
                               "recorded_at": "t0"},
        "implementation_review_stages": {
            "LOCAL_MODEL_IMPLEMENTATION_REVIEW": {"verdict": "APPROVE", "reviewer_model": "a/x", "verdict_sha256": "0" * 64},
            "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW": {"verdict": "APPROVE", "reviewer_model": "o/y", "verdict_sha256": "0" * 64}}}
state = {"schema_version": 1, "work_items": {"wi": item}}
record = {"flow_id": "f1", "status": "passed", "head": sha["c3"], "ran_at": "t1", "summary": {"z": 1, "a": 2},
          "log_digest": "0" * 64, "run_ref": "run-1", "reporter": "tester"}
facts = {"pr": {"number": 7, "url": "u"}, "state": "open", "head": sha["c3"], "review_decision": "CHANGES_REQUESTED",
         "reviewed_head": sha["c3"], "checks": {"state": "success", "failing": []}, "review_id": "R1", "findings": None}
query = {"facts": facts, "raw": "[]", "raw_sha256": "0" * 64, "repository": "o/r", "queried_commit": sha["c2"],
         "gh_path": "/usr/bin/gh", "gh_sha256": "a" * 64,
         "owner_argv": ["/usr/bin/gh", "repo", "view", "o/r", "--json", "isInOrganization"],
         "owner_type": "User", "owner_raw_sha256": "b" * 64}
raw = json.dumps([{"number": 8, "url": "u8", "state": "OPEN", "headRefOid": sha["c3"], "reviewDecision": "CHANGES_REQUESTED",
                   "reviews": [{"id": "R2", "state": "CHANGES_REQUESTED", "commit": {"oid": sha["c3"]}, "body": "fix"}],
                   "statusCheckRollup": []}])
payload = {"forge": {"source": "github", "query": "pr-list-v1", "repository": "o/r", "queried_commit": sha["c3"],
                     "fetched_at": "t2", "fetched_by": {"name": "orch", "version": "1"}, "raw": raw,
                     "raw_sha256": hashlib.sha256(raw.encode()).hexdigest()}, "run_ref": "run-2"}
policy = {"pr_review": {"enabled": True, "reopen_on": ["changes_requested", "checks_failed"]}}
status = {"reachable": True, "cause": None, "inputs": {"bundle_id": "1" * 64, "current_review_content_id": ident}}
workflow_state.technical_approval_gate_status = lambda r, s, w: copy.deepcopy(status)
out = []
def step(name, f):
    try:
        v = f()
        out.append([name, list(v) if isinstance(v, tuple) else v])
    except Exception as exc:
        out.append([name, "%s: %s" % (type(exc).__name__, exc)])
    out.append(["calls", calls[:]])
    calls.clear()
step("anchor", lambda: g.anchor_of(root, "wi", item))
step("anchor-reviewed-head", lambda: g.anchor_of(root, "wi", {**item, "technical_approval": None, "reviewed_implementation_head": sha["c2"]}))
for label in ("c3", "c4", "c1", "t1"):
    step("position-" + label, lambda label=label: g.position_of(root, "wi", item, sha[label]))
step("position-given", lambda: g.position_of(root, "wi", item, "no-such-rev", identity_at_head="other"))
step("require", lambda: g._require_head(root, sha["c4"], "pr"))
step("functional", lambda: g.ingest_functional_evidence(root, state, "wi", record, now="n1"))
state = out[-2][1][0]
step("store", lambda: g.store_workflow_pr_fact(root, state, "wi", query, now="n2", run_ref="run-3"))
state = out[-2][1][0]
step("reported", lambda: g.ingest_pr_facts(root, state, "wi", payload, now="n3", repository="o/r"))
step("keys", lambda: g.actionable_pr_keys(root, state, "wi", policy))
step("candidate", lambda: g.reopen_candidate(root, state, "wi", policy))
step("invalidation", lambda: {k: list(v) if isinstance(v, tuple) else v for k, v in g.apply_invalidation(root, state, "wi", state["work_items"]["wi"]["gate_evidence"]["pr"], previous={"state": "closed"}).items()})
step("acceptance", lambda: g.evaluate_gate(root, state, "wi", "acceptance"))
step("technical", lambda: g.evaluate_gate(root, state, "wi", "technical_approval"))
step("assert", lambda: g.assert_acceptance_evidence_current(root, state, "wi"))
step("approved", lambda: g.pr_approved_requirements(root, state, "wi"))
step("invalidation-none", lambda: {k: list(v) if isinstance(v, tuple) else v for k, v in g.apply_invalidation(root, state, "wi", None).items()})
step("human", lambda: g.evaluate_gate(root, {"work_items": {"wi": {**item, "governing_workflow_version": "1"}}}, "wi", "plan_approval"))
aic = lambda wi, stage="implementation": workflow_state.approval_is_current(root, wi, stage=stage, base_commit=sha["c0"])
step("aic-current", lambda: aic(item))
step("aic-no-approved-id", lambda: aic({**item, "technical_approval": {"status": "CURRENT"}}))
step("aic-no-type-no-id", lambda: aic({k: v for k, v in item.items() if k not in ("work_item_type", "work_item_id")}))
step("aic-plan-absent", lambda: aic(item, "plan"))
step("aic-stale", lambda: aic({**item, "technical_approval": {**item["technical_approval"], "status": "STALE"}}))
print(json.dumps({"ident": ident, "item": item, "record": record, "query": query, "payload": payload,
                  "policy": policy, "status": status, "steps": out}, indent=2, ensure_ascii=False))
"#;

struct Status(Value);

impl ReviewGateStatusSeam for Status {
    fn plan_approval_gate_status(&self, _: &Path, _: &Value, _: &Value) -> Result<Value, Error> {
        unreachable!("the sequence evaluates no plan gate")
    }
    fn technical_approval_gate_status(
        &self,
        _: &Path,
        _: &Value,
        _: &Value,
    ) -> Result<Value, Error> {
        Ok(self.0.clone())
    }
}

fn rust_sequence(root: &Path, py: &Value) -> Value {
    let rec = Recording {
        inner: SystemGit::default(),
        calls: Mutex::new(Vec::new()),
    };
    let cache = GpCache::new();
    let cx = Gp::new(&rec, &cache);
    let (temp, environ) = (SystemTempRoot, SystemEnviron);
    let forge = Forge {
        git: &rec,
        temp: &temp,
        environ: &environ,
    };
    let status = Status(py["status"].clone());
    let item = &py["item"];
    let wi = json!("wi");
    let sha = |label: &str| -> Value { py["shas"][label].clone() };
    let mut state = json!({"schema_version": 1, "work_items": {"wi": item.clone()}});
    let mut out: Vec<Value> = Vec::new();
    let step = |out: &mut Vec<Value>, name: &str, r: Result<Value, Error>| {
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
    let opt = |v: Option<Value>| v.unwrap_or(Value::Null);
    let pair = |(a, b): (Value, Value)| json!([a, b]);
    step(
        &mut out,
        "anchor",
        g::anchor_of(cx, root, &wi, item).map(opt),
    );
    let mut reviewed = item.clone();
    reviewed["technical_approval"] = Value::Null;
    reviewed["reviewed_implementation_head"] = sha("c2");
    step(
        &mut out,
        "anchor-reviewed-head",
        g::anchor_of(cx, root, &wi, &reviewed).map(opt),
    );
    for label in ["c3", "c4", "c1", "t1"] {
        step(
            &mut out,
            &format!("position-{label}"),
            g::position_of(cx, root, &wi, item, &sha(label), &Value::Null, &Value::Null),
        );
    }
    step(
        &mut out,
        "position-given",
        g::position_of(
            cx,
            root,
            &wi,
            item,
            &json!("no-such-rev"),
            &json!("other"),
            &Value::Null,
        ),
    );
    step(
        &mut out,
        "require",
        g::require_head(cx, root, &sha("c4"), "pr").map(Value::String),
    );
    let r = g::ingest_functional_evidence(cx, root, &state, &wi, &py["record"], &json!("n1"));
    if let Ok((s, _)) = &r {
        state = s.clone();
    }
    step(&mut out, "functional", r.map(pair));
    let r = g::store_workflow_pr_fact(
        cx,
        root,
        &state,
        &wi,
        &py["query"],
        &json!("n2"),
        &json!("run-3"),
    );
    if let Ok((s, _)) = &r {
        state = s.clone();
    }
    step(&mut out, "store", r.map(pair));
    step(
        &mut out,
        "reported",
        g::ingest_pr_facts(
            cx,
            &forge,
            root,
            &state,
            &wi,
            &py["payload"],
            &json!("n3"),
            &json!("o/r"),
        )
        .map(pair),
    );
    let policy = &py["policy"];
    step(
        &mut out,
        "keys",
        g::actionable_pr_keys(cx, root, &state, &wi, policy).map(Value::Array),
    );
    step(
        &mut out,
        "candidate",
        g::reopen_candidate(cx, root, &state, &wi, policy).map(opt),
    );
    let fact = state["work_items"]["wi"]["gate_evidence"]["pr"].clone();
    step(
        &mut out,
        "invalidation",
        g::apply_invalidation(cx, root, &state, &wi, &fact, &json!({"state": "closed"})),
    );
    step(
        &mut out,
        "acceptance",
        g::evaluate_gate(cx, &status, root, &state, &wi, &json!("acceptance")),
    );
    step(
        &mut out,
        "technical",
        g::evaluate_gate(cx, &status, root, &state, &wi, &json!("technical_approval")),
    );
    step(
        &mut out,
        "assert",
        g::assert_acceptance_evidence_current(cx, &status, root, &state, &wi),
    );
    step(
        &mut out,
        "approved",
        g::pr_approved_requirements(cx, root, &state, &wi).map(Value::Array),
    );
    step(
        &mut out,
        "invalidation-none",
        g::apply_invalidation(cx, root, &state, &wi, &Value::Null, &Value::Null),
    );
    let mut v1 = item.clone();
    v1["governing_workflow_version"] = json!("1");
    step(
        &mut out,
        "human",
        g::evaluate_gate(
            cx,
            &status,
            root,
            &json!({"work_items": {"wi": v1}}),
            &wi,
            &json!("plan_approval"),
        ),
    );
    let aic = |wi: &Value, stage: &str| {
        approval_is_current(&rec, root, wi, &json!(stage), &sha("c0"), "HEAD").map(Value::Bool)
    };
    step(&mut out, "aic-current", aic(item, "implementation"));
    let mut no_id = item.clone();
    no_id["technical_approval"] = json!({"status": "CURRENT"});
    step(
        &mut out,
        "aic-no-approved-id",
        aic(&no_id, "implementation"),
    );
    let mut bare = item.clone();
    bare.as_object_mut().unwrap().shift_remove("work_item_type");
    bare.as_object_mut().unwrap().shift_remove("work_item_id");
    step(&mut out, "aic-no-type-no-id", aic(&bare, "implementation"));
    step(&mut out, "aic-plan-absent", aic(item, "plan"));
    let mut stale = item.clone();
    stale["technical_approval"]["status"] = json!("STALE");
    step(&mut out, "aic-stale", aic(&stale, "implementation"));
    Value::Array(out)
}

fn pretty(v: &Value) -> String {
    String::from_utf8(workflow_core::json::canonical_state_bytes(v).unwrap()).unwrap()
}

#[test]
fn the_answers_their_key_order_and_the_git_calls_are_the_python_ones() {
    let scripts = wf_root().join("scripts");
    if !scripts.join("workflow_gate_policy.py").exists() {
        eprintln!("SKIP: scripts/workflow_gate_policy.py not found");
        return;
    }
    if Command::new("python3").arg("-c").arg("").output().is_err() {
        eprintln!("SKIP: python3 not runnable");
        return;
    }
    let dir = TestDir::new("seq");
    let shas = fixture(&dir.0);
    let out = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args(["-c", SEQUENCE])
        .arg(&scripts)
        .arg(&dir.0)
        .arg(shas.to_string())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    let mut py: Value = serde_json::from_str(&text).unwrap();
    py["shas"] = shas;
    let rs = rust_sequence(&dir.0, &py);
    let (want, got) = (pretty(&py["steps"]), pretty(&rs));
    if want != got {
        for (n, (a, b)) in want.lines().zip(got.lines()).enumerate() {
            assert_eq!(a, b, "first difference at line {}", n + 1);
        }
        assert_eq!(want.lines().count(), got.lines().count());
    }
    // The sequence did real work: every step answered, the gates ran git.
    let steps = py["steps"].as_array().unwrap();
    assert!(steps.iter().any(|s| s[0] == "calls"
        && s[1]
            .as_array()
            .is_some_and(|c| c.iter().any(|c| c[0][0] == "merge-base"))));
    assert_eq!(steps[1][0], "calls");
    let answer = |name: &str| &steps.iter().find(|s| s[0] == name).unwrap()[1];
    for name in ["functional", "store", "reported"] {
        assert!(answer(name).is_array(), "{name}: {}", answer(name));
    }
    assert!(answer("acceptance")["requirements"].is_array());
    assert!(
        answer("technical")["evidence"].is_object(),
        "{}",
        answer("technical")
    );
    assert_eq!(answer("position-c4"), "ahead");
    assert_eq!(answer("position-c1"), "behind");
    assert_eq!(answer("position-t1"), "equal");
    assert_eq!(
        answer("keys")[0]["cause"],
        "changes_requested",
        "{}",
        answer("keys")
    );
}

#[test]
fn the_gate_status_stand_in_names_the_function() {
    let seam = g::GateStatusNotPorted;
    let root = Path::new(".");
    for (name, r) in [
        (
            "plan_approval_gate_status",
            seam.plan_approval_gate_status(root, &Value::Null, &Value::Null),
        ),
        (
            "technical_approval_gate_status",
            seam.technical_approval_gate_status(root, &Value::Null, &Value::Null),
        ),
    ] {
        let e = r.unwrap_err();
        assert_eq!(e.class_name(), "NotImplementedError");
        assert_eq!(
            e.message(),
            format!("workflow_state.{name} is not ported (slices 5f/5g)")
        );
    }
}
