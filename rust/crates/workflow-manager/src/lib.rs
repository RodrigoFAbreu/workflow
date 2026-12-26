//! The Rust port of the Workflow Manager (reference: v1.23.3).
//!
//! One Rust module per Python module of `workflow_manager/`, with the same name.
//! `parity_ops` is the parity harness's way in; `pyops` holds the Python operators they share.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod advice;
#[cfg(test)]
mod archive_tests;
pub mod child_env;
pub mod cli;
pub mod compatibility;
pub mod coverage;
pub mod install;
pub mod installation;
pub mod package;
mod parity_advice;
mod parity_compatibility;
mod parity_install;
pub mod parity_ops;
mod parity_package;
mod parity_release;
mod parity_report;
mod parity_retention;
mod parity_retention_alert;
mod parity_retention_cleanup;
mod parity_retention_policy;
mod parity_retention_prune;
mod parity_source;
mod parity_transport;
mod pyops;
pub mod release;
pub mod retention;
pub mod retention_alert;
pub mod retention_alert_json;
pub mod retention_cleanup;
pub mod retention_policy;
pub mod retention_prune;
pub mod retention_run;
pub mod retention_unattended;
pub mod source;
mod tar;
pub mod transport;
mod url;
