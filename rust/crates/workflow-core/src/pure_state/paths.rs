//! Repository paths of the plan-approval journal, the identity lock, the ledger status and the
//! WF8c evidence, and the two idempotent closes.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::constants::{PLAN_APPROVAL_JOURNAL_PATH, WORKTREE_IDENTITY_LOCK_PATH};
use crate::errors::WorkflowError;
use crate::fingerprint::validate_work_item_id;
use crate::plan_guard::plan_approval_owner_progress_path;
use crate::pyfmt::os::{py_join, unlink_missing_ok};
use crate::pyfmt::py_path_str;
use crate::pyfmt::py_str_value;

/// `PLAN_APPROVAL_JOURNAL_PATH`, the default `path` of the journal functions.
pub fn default_journal_path() -> &'static Path {
    Path::new(PLAN_APPROVAL_JOURNAL_PATH)
}

/// `WORKTREE_IDENTITY_LOCK_PATH`, the default `path` of `identity_document_lock_path`.
pub fn default_identity_lock_path() -> &'static Path {
    Path::new(WORKTREE_IDENTITY_LOCK_PATH)
}

/// `plan_approval_journal_path(repo_root, path)` (line 3197): `repo_root / path`.
pub fn plan_approval_journal_path(repo_root: &Path, path: &Path) -> PathBuf {
    py_join(repo_root, path)
}

/// `identity_document_lock_path(repo_root, path)` (line 5454): `repo_root / path`.
pub fn identity_document_lock_path(repo_root: &Path, path: &Path) -> PathBuf {
    py_join(repo_root, path)
}

/// `close_plan_approval_journal(repo_root, path)` (line 3400): delete the journal; an absent
/// journal is success, any other failure is the `OSError` of `Path.unlink`.
pub fn close_plan_approval_journal(repo_root: &Path, path: &Path) -> Result<(), WorkflowError> {
    unlink_missing_ok(&plan_approval_journal_path(repo_root, path))
}

/// `_close_plan_approval_owner_progress(repo_root, owner_token)` (line 3968).
pub fn close_plan_approval_owner_progress(
    repo_root: &Path,
    owner_token: &str,
) -> Result<(), WorkflowError> {
    unlink_missing_ok(&plan_approval_owner_progress_path(repo_root, owner_token)?)
}

fn registry_artifact(work_item_id: &Value, suffix: &str) -> Result<PathBuf, WorkflowError> {
    validate_work_item_id(work_item_id)?;
    Ok(PathBuf::from(py_path_str(&format!(
        "docs/ai-workflow/registry/{}{suffix}",
        py_str_value(work_item_id)
    ))))
}

/// `ledger_status_path_for_work_item(work_item_id)` (line 12153):
/// `docs/ai-workflow/registry/<id>-ledger-status.json` after `validate_work_item_id`.
pub fn ledger_status_path_for_work_item(work_item_id: &Value) -> Result<PathBuf, WorkflowError> {
    registry_artifact(work_item_id, "-ledger-status.json")
}

/// `wf8c_evidence_path_for_work_item(work_item_id)` (line 12162):
/// `docs/ai-workflow/registry/<id>-wf8c-evidence.json` after `validate_work_item_id`.
pub fn wf8c_evidence_path_for_work_item(work_item_id: &Value) -> Result<PathBuf, WorkflowError> {
    registry_artifact(work_item_id, "-wf8c-evidence.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::os::unix::ffi::OsStrExt;

    #[test]
    fn names_and_refusals() {
        // `Path` equality compares components, so the text is compared as bytes
        let same = |p: PathBuf, want: &str| assert_eq!(p.as_os_str().as_bytes(), want.as_bytes());
        same(
            ledger_status_path_for_work_item(&json!("m-1")).unwrap(),
            "docs/ai-workflow/registry/m-1-ledger-status.json",
        );
        assert_eq!(
            wf8c_evidence_path_for_work_item(&json!("M 1"))
                .unwrap_err()
                .frame_text(),
            "InvalidWorkItemIdError: M 1"
        );
        same(
            plan_approval_journal_path(Path::new("r/"), default_journal_path()),
            "r/.ai-review/runtime/PLAN_APPROVAL_JOURNAL.json",
        );
        same(
            plan_approval_journal_path(Path::new("//"), default_journal_path()),
            "//.ai-review/runtime/PLAN_APPROVAL_JOURNAL.json",
        );
    }
}
