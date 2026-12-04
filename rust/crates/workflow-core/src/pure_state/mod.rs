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
//! Wrong JSON types reproduce CPython's own exception (`crate::pyfmt::ops`), because these
//! functions take state, registry and config values an agent can hand-edit (D-011).

pub mod bundle_generation;
pub mod config;
pub mod confirmation;
pub mod literals;
pub mod paths;
pub mod registry;
pub mod verifier;
pub mod views;

use crate::errors::WorkflowError;

pub(crate) fn raise(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}
