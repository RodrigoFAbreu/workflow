//! The parity-harness operations of slice GP-3: the `gate_policy.<function>` ops of
//! `workflow-core-parity-shim` for the evidence half of `workflow_gate_policy`, mirroring the
//! `gp3_*` wrappers of `rust/parity/adapters/parity_wrappers.py`. Every op runs the optional
//! `setup` steps (GP-2's) in the working directory, then the call against the real git with one
//! [`GpCache`]. `evaluate_gate` and `assert_acceptance_evidence_current` answer the two
//! `workflow_state` gate-status functions from a `gate_status` argument
//! (`{"<function>": <status>}`; a missing one is `NotImplementedError: <function> is not canned by
//! this case`), as the Python wrapper patches them; `"@native"` runs the native seam of slice 5f
//! ([`crate::git_transitions_5f_policy::NativeReviewGateStatus`]) on both sides. A two-element answer `[new_state, result]` is
//! a list.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::fingerprint_ops::Frame;
use crate::forge::{Forge, SystemEnviron};
use crate::gate_policy_evidence_git as g;
use crate::gate_policy_history::{Gp, GpCache};
use crate::gate_policy_history_ops::run_steps;
use crate::git::{GitRunner, SystemGit};
use crate::pure_state_ops::{json_frame, str_frame, BadArgs, Call};
use crate::pyfmt::os::py_normalize;
use crate::temp::SystemTempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn frame(r: R<Value>) -> Frame {
    match r {
        Ok(Value::String(s)) => str_frame(s),
        Ok(v) => json_frame(&v),
        Err(e) => Frame {
            tag: "exception",
            payload: format!("{}: {}", e.class_name(), e.message()).into_bytes(),
        },
    }
}

/// The canned `workflow_state` gate-status functions of one case.
pub(crate) struct CannedStatus<'a>(pub(crate) Option<&'a Value>);

impl CannedStatus<'_> {
    fn answer(&self, name: &str) -> R<Value> {
        match self.0.and_then(|v| v.get(name)) {
            Some(v) => Ok(v.clone()),
            None => Err(Error::builtin(
                "NotImplementedError",
                format!("{name} is not canned by this case"),
            )),
        }
    }
}

impl g::ReviewGateStatusSeam for CannedStatus<'_> {
    fn plan_approval_gate_status(&self, _: &Path, _: &Value, _: &Value) -> R<Value> {
        self.answer("plan_approval_gate_status")
    }
    fn technical_approval_gate_status(&self, _: &Path, _: &Value, _: &Value) -> R<Value> {
        self.answer("technical_approval_gate_status")
    }
}

fn pair((a, b): (Value, Value)) -> Value {
    Value::Array(vec![a, b])
}

const OPS: [&str; 16] = [
    "identity_at",
    "anchor_of",
    "is_ancestor",
    "position_of",
    "current_at_anchor",
    "_require_head",
    "ingest_functional_evidence",
    "functional_record_current",
    "ingest_pr_facts",
    "store_workflow_pr_fact",
    "actionable_pr_keys",
    "reopen_candidate",
    "apply_invalidation",
    "evaluate_gate",
    "assert_acceptance_evidence_current",
    "pr_approved_requirements",
];

/// Run the GP-3 op `gate_policy.<name>`; `Ok(None)` when `name` is not one of them.
pub(crate) fn call(name: &str, c: &Call<'_>) -> Result<Option<Frame>, BadArgs> {
    if !OPS.contains(&name) {
        return Ok(None);
    }
    let (a1, a2, a3) = (Some(1), Some(2), Some(3));
    let root_text = c.string(Some(0), "repo_root")?;
    // `Path(repo_root)`.
    let root: PathBuf = py_normalize(Path::new(root_text));
    let root = root.as_path();
    run_steps(c.get(None, "setup"))?;
    let git = SystemGit::default();
    let cache = GpCache::new();
    let cx = Gp::new(&git as &dyn GitRunner, &cache);
    let null = Value::Null;
    let kw = |k: &str| c.get(None, k).unwrap_or(&null);
    let canned = CannedStatus(c.get(None, "gate_status"));
    let temp = crate::temp::FixedRootTemp::new(".");
    let native = crate::git_transitions_5f_policy::NativeReviewGateStatus {
        git: &git,
        temp: &temp,
    };
    let status: &dyn g::ReviewGateStatusSeam = match c.get(None, "gate_status") {
        Some(Value::String(s)) if s == "@native" => &native,
        _ => &canned,
    };
    let result: R<Value> = match name {
        "identity_at" => g::identity_at(
            cx,
            root,
            c.value(a1, "work_item_id")?,
            c.value(a2, "work_item")?,
            c.value(a3, "head")?,
        )
        .map(Value::String),
        "anchor_of" => g::anchor_of(
            cx,
            root,
            c.value(a1, "work_item_id")?,
            c.value(a2, "work_item")?,
        )
        .map(|a| a.unwrap_or(Value::Null)),
        "is_ancestor" => g::is_ancestor(
            cx,
            root,
            c.value(a1, "ancestor")?,
            c.value(a2, "descendant")?,
        )
        .map(Value::Bool),
        "position_of" => g::position_of(
            cx,
            root,
            c.value(a1, "work_item_id")?,
            c.value(a2, "work_item")?,
            c.value(a3, "head")?,
            kw("identity_at_head"),
            kw("anchor"),
        ),
        "current_at_anchor" => g::current_at_anchor(
            cx,
            root,
            c.value(a1, "work_item_id")?,
            c.value(a2, "work_item")?,
            c.value(a3, "head")?,
            kw("identity_at_head"),
            kw("anchor"),
        )
        .map(Value::Bool),
        "_require_head" => g::require_head(cx, root, c.value(a1, "head")?, c.string(a2, "prefix")?)
            .map(Value::String),
        "ingest_functional_evidence" => g::ingest_functional_evidence(
            cx,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
            c.value(a3, "record")?,
            c.value(None, "now")?,
        )
        .map(pair),
        "functional_record_current" => g::functional_record_current(
            cx,
            root,
            c.value(a1, "work_item_id")?,
            c.value(a2, "work_item")?,
            c.value(a3, "record")?,
            kw("anchor"),
        )
        .map(Value::Bool),
        "ingest_pr_facts" => {
            let (temp, environ) = (SystemTempRoot, SystemEnviron);
            let f = Forge {
                git: &git,
                temp: &temp,
                environ: &environ,
            };
            g::ingest_pr_facts(
                cx,
                &f,
                root,
                c.value(a1, "state")?,
                c.value(a2, "work_item_id")?,
                c.value(a3, "payload")?,
                c.value(None, "now")?,
                kw("repository"),
            )
            .map(pair)
        }
        "store_workflow_pr_fact" => g::store_workflow_pr_fact(
            cx,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
            c.value(a3, "query")?,
            c.value(None, "now")?,
            kw("run_ref"),
        )
        .map(pair),
        "actionable_pr_keys" => g::actionable_pr_keys(
            cx,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
            c.value(a3, "policy")?,
        )
        .map(Value::Array),
        "reopen_candidate" => g::reopen_candidate(
            cx,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
            c.value(a3, "policy")?,
        )
        .map(|v| v.unwrap_or(Value::Null)),
        "apply_invalidation" => g::apply_invalidation(
            cx,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
            c.value(a3, "fact")?,
            kw("previous"),
        ),
        "evaluate_gate" => g::evaluate_gate(
            cx,
            status,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
            c.value(a3, "gate_id")?,
        ),
        "assert_acceptance_evidence_current" => g::assert_acceptance_evidence_current(
            cx,
            status,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
        ),
        "pr_approved_requirements" => g::pr_approved_requirements(
            cx,
            root,
            c.value(a1, "state")?,
            c.value(a2, "work_item_id")?,
        )
        .map(Value::Array),
        _ => return Ok(None),
    };
    Ok(Some(frame(result)))
}
