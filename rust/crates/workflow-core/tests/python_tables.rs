//! Port slice 3a: the generated tables, the exception model and the constants
//! against the frozen Python (`scripts/workflow_state.py`).
//!
//! Regenerate-and-compare tests run the committed generators with `python3`;
//! they are skipped (with a message) only when the Python source or `python3`
//! is absent, e.g. when the crate is built outside the repository.

mod frozen;

use std::path::PathBuf;
use std::process::Command;

use serde_json::Value;
use workflow_core::constants;
use workflow_core::errors::{ancestry, is_a, is_workflow_class, Attr, WorkflowError};
use workflow_core::exception_table::EXCEPTION_CLASSES;
use workflow_core::pyconst::Lit;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// Run a generator; `None` (skip) when there is no Python source or no python3.
fn generate(script: &str, args: &[&str]) -> Option<(bool, Vec<u8>)> {
    let root = repo();
    let scripts = frozen::scripts()?;
    if !scripts.join("workflow_state.py").exists() {
        eprintln!(
            "skipped: workflow_state.py not found in {}",
            scripts.display()
        );
        return None;
    }
    let out = match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg(root.join("rust/codegen").join(script))
        .args(args)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skipped: python3 not runnable: {e}");
            return None;
        }
    };
    Some((out.status.success(), out.stdout))
}

fn committed(name: &str) -> Vec<u8> {
    std::fs::read(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(name)).unwrap()
}

#[test]
fn exception_table_is_the_generated_one() {
    let Some((ok, out)) = generate("gen_workflow_state_tables.py", &["--print", "exceptions"])
    else {
        return;
    };
    assert!(ok);
    assert!(
        out == committed("src/exception_table.rs"),
        "exception_table.rs is stale: rerun gen_workflow_state_tables.py --write"
    );
}

#[test]
fn constants_are_the_generated_ones() {
    let Some((ok, out)) = generate("gen_workflow_state_tables.py", &["--print", "constants"])
    else {
        return;
    };
    assert!(ok);
    assert!(
        out == committed("src/constants.rs"),
        "constants.rs is stale: rerun gen_workflow_state_tables.py --write"
    );
}

#[test]
fn constants_equal_the_live_module() {
    // Imports workflow_state for real and compares every ported constant with its live value.
    let Some((ok, out)) = generate("gen_workflow_state_tables.py", &["--verify"]) else {
        return;
    };
    assert!(ok, "{}", String::from_utf8_lossy(&out));
}

#[test]
fn exception_vectors_are_the_generated_ones() {
    let Some((ok, out)) = generate("gen_exception_vectors.py", &[]) else {
        return;
    };
    assert!(ok);
    assert!(
        out == committed("tests/exception_vectors.json"),
        "exception_vectors.json is stale: rerun gen_exception_vectors.py"
    );
}

fn vectors() -> Value {
    serde_json::from_slice(&committed("tests/exception_vectors.json")).unwrap()
}

#[test]
fn class_table_and_ancestry_match_python_mro() {
    let v = vectors();
    let classes = v["classes"].as_array().unwrap();
    assert_eq!(classes.len(), 274);
    assert_eq!(EXCEPTION_CLASSES.len(), 274);
    for c in classes {
        let name = c["class"].as_str().unwrap();
        assert!(is_workflow_class(name), "{name} missing from the table");
        let want: Vec<&str> = c["ancestry"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert_eq!(ancestry(name), want, "{name}");
        for a in &want {
            assert!(is_a(name, a));
        }
        assert_eq!(workflow_core::errors::parent_of(name), c["parent"].as_str());
        // `new` accepts every class of the public namespace, imported ones included.
        assert_eq!(WorkflowError::new(name, "m").class(), name);
    }
    let builtins = v["builtin_classes"].as_array().unwrap();
    assert_eq!(
        builtins.len(),
        workflow_core::exception_table::BUILTIN_EXCEPTION_CLASSES.len()
    );
    for c in builtins {
        let name = c["class"].as_str().unwrap();
        let want: Vec<&str> = c["ancestry"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x.as_str().unwrap())
            .collect();
        assert_eq!(ancestry(name), want, "{name}");
    }
    for (child, parent) in [
        ("FileNotFoundError", "OSError"),
        ("IsADirectoryError", "OSError"),
        ("UnicodeDecodeError", "ValueError"),
        ("JSONDecodeError", "ValueError"),
        ("CalledProcessError", "SubprocessError"),
        ("KeyError", "LookupError"),
    ] {
        assert!(is_a(child, parent), "{child} is a {parent}");
    }
    assert!(is_a("InvalidGatePolicyError", "GatePolicyError"));
    assert!(is_a("InvalidWorkItemIdError", "Exception"));
    assert!(!is_a("ValueError", "OSError"));
    // Siblings and unrelated classes are not caught by an `except` of another branch.
    assert!(is_a("LifecycleLockOrderError", "LifecycleRefusalError"));
    assert!(!is_a("LifecycleRefusalError", "LifecycleLockOrderError"));
    assert!(!is_a("CorruptJsonError", "LifecycleRefusalError"));
    assert!(is_a("CorruptJsonError", "Exception"));
    assert_eq!(ancestry("NoSuchError"), ["NoSuchError"]);
}

fn s(v: &Value) -> String {
    v.as_str().unwrap().to_string()
}

fn attr_json(a: &Attr) -> Value {
    match a {
        Attr::Str(x) => Value::String(x.clone()),
        Attr::OptStr(x) => x.clone().map(Value::String).unwrap_or(Value::Null),
        Attr::Json(v) => v.clone(),
        Attr::StrList(l) => Value::Array(l.iter().cloned().map(Value::String).collect()),
    }
}

fn build(ctor: &str, class: &str, a: &[Value]) -> WorkflowError {
    let opt = |v: &Value| if v.is_null() { None } else { Some(s(v)) };
    match ctor {
        "no_checkpoint_ready" => WorkflowError::no_checkpoint_ready(s(&a[0]), s(&a[1])),
        "incomplete_checkpoints_for_self_review" => {
            WorkflowError::incomplete_checkpoints_for_self_review(s(&a[0]), a.get(1).and_then(opt))
        }
        "checkpoint_origination_unprovable" => {
            WorkflowError::checkpoint_origination_unprovable(s(&a[0]), a[1].clone())
        }
        "identity_reference_undecidable" => {
            WorkflowError::identity_reference_undecidable(s(&a[0]), a[1].clone())
        }
        "lifecycle_refusal" => WorkflowError::lifecycle_refusal(
            class,
            s(&a[0]),
            a.get(1).filter(|v| !v.is_null()).cloned(),
        ),
        "backlog_script_unavailable" => WorkflowError::backlog_script_unavailable(s(&a[0])),
        "completion_phase_not_reachable" => {
            WorkflowError::completion_phase_not_reachable(s(&a[0]), s(&a[1]))
        }
        "acceptance_preflight" => WorkflowError::acceptance_preflight(s(&a[0]), s(&a[1])),
        "findings_record_preflight" => WorkflowError::findings_record_preflight(s(&a[0]), s(&a[1])),
        "floor_commit_preflight" => WorkflowError::floor_commit_preflight(s(&a[0]), s(&a[1])),
        "floor_recovery_refused" => WorkflowError::floor_recovery_refused(s(&a[0]), s(&a[1])),
        "acceptance_cli_refusal" => WorkflowError::acceptance_cli_refusal(s(&a[0]), s(&a[1])),
        "gate_policy_file_invalid" => WorkflowError::gate_policy_file_invalid(
            class,
            s(&a[0]),
            a[1].as_array().unwrap().iter().map(s).collect(),
        ),
        other => panic!("unknown constructor {other}"),
    }
}

#[test]
fn every_custom_constructor_reproduces_python() {
    let v = vectors();
    let rows = v["constructors"].as_array().unwrap();
    assert_eq!(rows.len(), 79);
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        let (ctor, class) = (
            row["ctor"].as_str().unwrap(),
            row["class"].as_str().unwrap(),
        );
        // The vector's args are positional, keyword arguments after them in name order.
        let args = row["args"].as_array().unwrap();
        // The lifecycle rows pass `evidence` as the second argument.
        let e = build(ctor, class, args);
        seen.insert(class.to_string());
        assert_eq!(e.class(), class);
        assert_eq!(e.message(), row["str"].as_str().unwrap(), "{ctor} {class}");
        assert_eq!(e.to_string(), row["str"].as_str().unwrap());
        for (name, want) in row["attrs"].as_object().unwrap() {
            let got = attr_json(
                e.attr(name)
                    .unwrap_or_else(|| panic!("{class} lacks {name}")),
            );
            assert_eq!(&got, want, "{class}.{name}");
        }
        assert_eq!(
            e.frame_text(),
            format!("{class}: {}", row["str"].as_str().unwrap())
        );
    }
    // 13 classes with a custom __init__ or class attribute, the 12 lifecycle subclasses and the uncommitted gate-policy subclass.
    assert_eq!(seen.len(), 13 + 12 + 1);
}

#[test]
fn a_bare_class_is_its_message() {
    let e = WorkflowError::new("CorruptJsonError", "x: boom");
    assert_eq!(e.frame_text(), "CorruptJsonError: x: boom");
    assert_eq!(vectors()["empty_exception_str"], "");
    assert!(e.is_a("Exception") && !e.is_a("LifecycleRefusalError"));
}

#[test]
#[should_panic]
fn an_unknown_class_is_refused() {
    let _ = WorkflowError::new("NotAWorkflowError", "m");
}

#[test]
#[should_panic]
fn a_lifecycle_constructor_refuses_a_foreign_class() {
    let _ = WorkflowError::lifecycle_refusal("CorruptJsonError", "m", None);
}

#[test]
fn spot_checked_constants() {
    // Values read from workflow_state.py (the live comparison above covers every constant).
    assert_eq!(
        constants::DEFAULT_STATE_PATH,
        "docs/ai-workflow/WORKFLOW_STATE.json"
    );
    assert_eq!(constants::SCHEMA_VERSION, 1);
    assert_eq!(constants::KNOWN_PHASES.len(), 20);
    assert_eq!(constants::TERMINAL_PHASES.len(), 1);
    assert!(constants::KNOWN_PHASES.contains(&"AWAITING_LOCAL_IMPLEMENTATION_REVIEW"));
    assert!(constants::TERMINAL_PHASES.contains(&"MILESTONE_COMPLETE"));
    assert_eq!(
        constants::STATE_LOCK_PATH,
        ".ai-review/runtime/WORKFLOW_STATE.lock"
    );
    assert!(!constants::_SHA256_HEX_RE.pattern.is_empty());
    assert!(matches!(
        constants::ACTIVATION_ROLLBACK_PREDECESSOR,
        Lit::Map(_)
    ));
}

#[test]
fn the_skip_list_is_pinned() {
    // Not ported on purpose: three mutable lock variables, the owner-token pattern (built with
    // `%`; `plan_guard::plan_approval_owner_token_ok` ports its check), the function-valued
    // dict, and the three class aliases (the exception table covers those).
    // The pre-flight table holds functions; its key set has its own test below.
    let Some((ok, out)) = generate("gen_workflow_state_tables.py", &["--skipped"]) else {
        return;
    };
    assert!(ok);
    let got: Vec<String> = String::from_utf8(out)
        .unwrap()
        .lines()
        .map(|l| l.split(':').next().unwrap().to_string())
        .collect();
    assert_eq!(
        got,
        [
            "_state_lock_held",
            "_held_primitives",
            "_guard_holder_locks",
            "_PLAN_APPROVAL_OWNER_TOKEN_RE",
            "_PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT",
            "GatePolicyConfirmationRejectedError",
            "GatePolicyFieldsChangedError",
            "InvalidGatePolicyError",
        ]
    );
}

#[test]
fn the_completion_pre_flight_key_set_is_the_live_one() {
    // `_PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT` is on the skip list above (its values are
    // functions); the ids it holds are the key set the Rust table copies by hand.
    let Some(scripts) = frozen::scripts() else {
        return;
    };
    if !scripts.join("workflow_state.py").exists() {
        eprintln!(
            "skipped: workflow_state.py not found in {}",
            scripts.display()
        );
        return;
    }
    let out = match Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .args([
            "-c",
            "import json, sys; sys.path.insert(0, sys.argv[1]); import workflow_state as w; \
             print(json.dumps(list(w._PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT)))",
        ])
        .arg(&scripts)
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            eprintln!("skipped: python3 not runnable: {e}");
            return;
        }
    };
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let live: Vec<String> = serde_json::from_slice(&out.stdout).unwrap();
    let ported: Vec<String> =
        workflow_core::pure_state::checkpoint_transitions::PRE_CHECKPOINT_COMPLETION_PRE_FLIGHT
            .iter()
            .map(|id| id.to_string())
            .collect();
    assert_eq!(ported, live);
}

#[test]
fn gate_policy_aliases_carry_their_real_values() {
    assert_eq!(constants::GATE_POLICY_ADOPTION_KEY, "gate_policy_adoption");
    assert_eq!(
        constants::GATE_POLICY_FLOOR_TRAILER,
        "Workflow-Gate-Policy-Floor"
    );
    assert_eq!(
        constants::GATE_POLICY_ADOPTION_SCOPE,
        ["gate_policy_adoption", "gate_policy_floor"]
    );
    assert!(constants::_NON_WRITER_VIOLATION_RE
        .pattern
        .ends_with("|state_transaction\\s*\\("));
}
