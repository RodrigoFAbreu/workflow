//! The Rust port of the Workflow Controller (reference: v1.35.1, D-030).
//!
//! One Rust module per Python module of `controller/`, with the same name. `value`, `pynum` and
//! `pytoml` replace parts of Python's own library.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod buildinfo;
pub mod checkpoint_claims;
pub mod conventional_commit;
pub mod decision;
pub mod errors;
pub mod evidence;
pub mod forge;
pub mod gitrepo;
pub mod handoff;
pub mod harness;
pub mod identity;
pub mod lock;
pub mod managed_repo;
pub mod milestone_branch;
pub mod parity_ops;
pub mod pr_report;
pub mod protocol;
pub mod protocol_schema;
pub mod pytoml;
pub mod release_notes;
pub mod release_txn;
pub mod repo_policy;
pub mod review_recorder;
pub mod review_rounds;
pub mod route_select;
pub mod routing;
pub mod runtime;
pub mod target_state;
pub mod version;
pub mod workflow_contract;

pub use workflow_pyvalue::{pynum, value};
