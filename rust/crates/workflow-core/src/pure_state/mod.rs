//! The pure helpers of `workflow_state.py` that steps 5c and 5d call (slice 3c-1): 34 functions
//! with no git and, apart from three plain file reads and two `unlink`s, no IO. Reference:
//! Workflow 2.29.17 on CPython 3.14 (D-002). See `docs/PURE_STATE.md` for the function table.
//!
//! * `config`: `default_config`, `validate_config`.
//! * `registry`: the registry's topological order and its coverage by the mapping.
//! * `paths`: the plan-approval journal, identity lock, ledger-status and WF8c evidence paths,
//!   and the two idempotent closes of a journal and an owner-progress record.
//! * `literals`: the authorization digests and literals, the claim reference, the trailer hint.
//! * `confirmation`: `validate_user_only_confirmation`.
//! * `bundle_generation`: the trailer role and the target and legal phases of a generation record.
//! * `views`: state bytes, work-item views, claim and witness validation, the acceptance CLIs'
//!   plain state, the state-revision step.
//! * `verifier`: the verifier driver, census and import-path helpers, the blob SHA-1, and the
//!   `state_writer:` / `review-subject:` declaration parsers.
//!
//! Slice 3c-2 adds the 38 helpers step 5e needs (`docs/PURE_STATE.md`):
//!
//! * `amendment`: the item view's `history` and `entry`, the canonical JSON digest, the request
//!   and resolution projections, the witness records, the journal's pinned resolution and the
//!   two clear literals.
//! * `authorization`: the takeover, abandoned-guard and release-sentence literals and the
//!   release-sentence check.
//! * `checkpoint`: `select_next_checkpoint`.
//! * `reconciliation`: the reconciliation table parser and its evidence files.
//! * `dispositions`: the Optional-finding dispositions file, report and record.
//! * `file_digests`: `_state_file_digest` and `_path_marker`.
//!
//! Wrong JSON types reproduce CPython's own exception (`crate::pyfmt::ops`), because these
//! functions take state, registry and config values an agent can hand-edit (D-011).

pub mod amendment;
pub mod authorization;
pub mod bundle_generation;
pub mod checkpoint;
pub mod config;
pub mod confirmation;
pub mod dispositions;
pub mod file_digests;
pub mod literals;
pub mod paths;
pub mod reconciliation;
pub mod registry;
pub mod verifier;
pub mod views;

use crate::errors::WorkflowError;

pub(crate) fn raise(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}
