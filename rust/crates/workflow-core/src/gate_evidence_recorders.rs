//! The two gate-evidence recorders of `workflow_state.py` (port step 6, slice R1):
//! `record_functional_evidence` and `record_pr_fact`. Each names its Python original and line
//! (Workflow 2.29.22).
//!
//! Both are the same thin wrapper: `_record_gate_evidence(Path(repo_root), lambda state:
//! gate_policy.ingest_...(Path(repo_root), state, ...))`, that is [`record_gate_evidence`] (the
//! `state_transaction` wrapper of [`crate::claims_io`], line 21746) around one of the native
//! writers of [`crate::gate_policy_evidence_git`]. The re-read of the state, the writer, the
//! pin check and the publication therefore run under one `state_lock`, and a refusal of the
//! writer (`EvidenceRefusedError`, a forge error) or of the publication writes nothing.
//!
//! They live in a module of their own rather than in [`crate::git_transitions_5f_policy`], whose
//! `query_and_store_pr_fact` is their sibling (the same wrapper around `store_workflow_pr_fact`
//! with the forge query inside the transaction): that file is already 1,300 lines and these two
//! share nothing with it but the wrapper, which is written the same way (a [`Stash`] carries the
//! git-seam error of a native writer through the `WorkflowError` the transaction body returns).
//! The parity ops are [`crate::pure_state_ops17`].

use std::path::Path;

use serde_json::Value;

use crate::claims_io::record_gate_evidence;
use crate::forge::Forge;
use crate::gate_policy_evidence_git::{ingest_functional_evidence, ingest_pr_facts};
use crate::gate_policy_history::Gp;
use crate::git_transitions_5e_claims::Stash;
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// `_record_gate_evidence(repo_root, writer)` for a native writer answering `(new_state,
/// result)`: the result of the writer, as the `dict` Python's `captured.update(result)` builds.
fn record(
    temp: &dyn TempRoot,
    repo_root: &Path,
    writer: impl FnOnce(&Value) -> R<(Value, Value)>,
) -> R<Value> {
    let stash = Stash::default();
    let captured = record_gate_evidence(
        repo_root,
        |state: &mut Value| {
            let (new_state, result) = writer(state).map_err(|e| stash.lower(e))?;
            let Value::Object(result) = result else {
                unreachable!("an ingest writer answers a dict")
            };
            Ok((new_state, result))
        },
        temp,
    )
    .map_err(|w| stash.raise(w))?;
    Ok(Value::Object(captured))
}

/// `record_functional_evidence(repo_root, work_item_id, record, *, now)`
/// (workflow_state.py:21758): ingests one flow's `functional_evidence` result in one state
/// transaction; returns `{flow_id, identity, stored}`.
pub fn record_functional_evidence(
    cx: Gp<'_>,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &Value,
    record_value: &Value,
    now: &Value,
) -> R<Value> {
    record(temp, repo_root, |state| {
        ingest_functional_evidence(cx, repo_root, state, work_item_id, record_value, now)
    })
}

/// `record_pr_fact(repo_root, work_item_id, payload, *, now, repository=None)`
/// (workflow_state.py:21766): ingests an orchestrator's `pr_review_result` into
/// `gate_evidence.pr_reported` in one state transaction; returns `{slot, fact}`. `forge` is the
/// seams the repository's `origin` is read through when `repository` is falsy.
// the arguments of the Python function plus the git, forge and temp seams
#[allow(clippy::too_many_arguments)]
pub fn record_pr_fact(
    cx: Gp<'_>,
    forge: &Forge<'_>,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &Value,
    payload: &Value,
    now: &Value,
    repository: &Value,
) -> R<Value> {
    record(temp, repo_root, |state| {
        ingest_pr_facts(
            cx,
            forge,
            repo_root,
            state,
            work_item_id,
            payload,
            now,
            repository,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gate_policy_history::GpCache;
    use crate::git::{GitRunner, SystemGit};
    use crate::temp::{FixedRootTemp, SystemTempRoot};
    use serde_json::json;

    /// The case the parity harness cannot reach (its git is always the real one, which
    /// answers a failing call as a refusal): an error of the git seam inside the writer is not a
    /// `WorkflowError`, so it is carried out of the transaction unchanged and the state file is
    /// left as it was.
    #[test]
    fn a_git_seam_error_of_the_writer_leaves_the_state_and_keeps_its_class() {
        let root = SystemTempRoot.make_dir("wc-recorders-").unwrap();
        let path = root.join("docs/ai-workflow/WORKFLOW_STATE.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let before = "{\"schema_version\": 1, \"work_items\": {\"wi\": {\"phase\": \"X\"}}}\n";
        std::fs::write(&path, before).unwrap();
        let git = SystemGit::with_program(root.join("no-such-git"));
        let cache = GpCache::new();
        let cx = Gp::new(&git as &dyn GitRunner, &cache);
        let temp = FixedRootTemp::new(&root);
        let record = json!({"flow_id": "f", "status": "passed", "head": "a".repeat(40),
            "ran_at": "t", "summary": {}, "log_digest": "0".repeat(64), "run_ref": null,
            "reporter": "r"});
        let err = record_functional_evidence(
            cx,
            &temp,
            &root,
            &json!("wi"),
            &record,
            &json!("2026-01-01T00:00:00Z"),
        )
        .unwrap_err();
        assert!(matches!(err, Error::Git(_)), "{err:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
}
