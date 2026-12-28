//! Shared code of the Rust port of the Workflow tooling.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod backlog;
pub mod backlog_bk1_ops;
pub mod backlog_bk2_ops;
pub mod backlog_cli;
pub mod backlog_commands;
mod backlog_io;
pub mod claims_io;
pub mod clock;
pub mod entropy;
pub mod errors;
pub mod feedback;
pub mod fingerprint;
pub mod fingerprint_changes;
pub mod fingerprint_changes_ops;
pub mod fingerprint_cli;
pub mod fingerprint_fg1_ops;
pub mod fingerprint_finalize;
pub mod fingerprint_from_pin;
pub mod fingerprint_git;
pub mod fingerprint_git_ops;
pub mod fingerprint_io;
pub mod fingerprint_manifest;
pub mod fingerprint_ops;
pub mod fingerprint_staging;
pub mod fingerprint_worktree;
pub mod forge;
pub mod forge_ops;
pub mod gate_evidence_recorders;
pub mod gate_policy;
pub mod gate_policy_evidence;
pub mod gate_policy_evidence_git;
pub mod gate_policy_evidence_git_ops;
pub mod gate_policy_history;
pub mod gate_policy_history_ops;
pub mod gate_policy_ops;
pub mod generator_g1;
pub mod git;
pub mod git_environment;
pub mod git_fingerprint;
pub mod git_state;
pub mod git_transitions;
pub mod git_transitions_5b;
pub mod git_transitions_5b_ops;
pub mod git_transitions_5c;
pub mod git_transitions_5c_claims;
pub mod git_transitions_5c_ops;
pub mod git_transitions_5d;
pub mod git_transitions_5d_ops;
pub mod git_transitions_5e;
pub mod git_transitions_5e_claims;
pub mod git_transitions_5e_lifecycle;
pub mod git_transitions_5e_ops;
pub mod git_transitions_5f;
pub mod git_transitions_5f_ops;
pub mod git_transitions_5f_policy;
pub mod git_transitions_5g;
pub mod git_transitions_5g2;
pub mod git_transitions_5g2_ops;
pub mod git_transitions_5g3;
pub mod git_transitions_5g3_ops;
pub mod git_transitions_5g_ops;
pub mod git_transitions_5h;
pub mod git_transitions_5h_ops;
pub mod git_transitions_ops;
pub mod ids;
pub mod json;
pub mod linecache;
pub(crate) mod linecache_codecs;
pub mod parity_ops;
pub mod plan_guard;
pub mod policy_records_git;
pub mod programs;
pub mod protocol_artifact;
pub mod protocol_cli;
pub mod protocol_helpers;
pub mod protocol_lookup;
pub mod protocol_next;
pub mod protocol_ops;
pub mod protocol_ops_p5b2;
pub mod protocol_ops_p5d;
pub mod protocol_reconcile;
pub mod protocol_record;
pub mod protocol_record_ops;
pub mod protocol_rows;
pub mod protocol_rows_p5a;
pub mod protocol_rows_p5b2;
pub mod protocol_rows_p5c;
pub mod protocol_rows_p5d;
pub mod protocol_rows_p5e;
pub mod protocol_rows_p5f;
pub mod protocol_verify;
pub mod pure_state;
pub mod pure_state_ops;
pub mod pure_state_ops10;
pub mod pure_state_ops11;
pub mod pure_state_ops12;
pub mod pure_state_ops13;
pub mod pure_state_ops14;
pub mod pure_state_ops15;
pub mod pure_state_ops16;
pub mod pure_state_ops17;
pub mod pure_state_ops2;
pub mod pure_state_ops3;
pub mod pure_state_ops4;
pub mod pure_state_ops5;
pub mod pure_state_ops6;
pub mod pure_state_ops7;
pub mod pure_state_ops8;
pub mod pure_state_ops9;
pub mod pyargparse;
pub mod pyast_ops;
pub mod pyconst;
pub mod pyfmt;
pub mod pyjson;
pub mod pytables;
pub mod retention;
pub mod retention_archive;
pub mod retention_rt1_ops;
pub mod retention_rt2_ops;
mod retention_rt3_ops;
pub mod rm;
pub mod state_io;
pub mod state_io_ops;
pub mod state_reader;
pub mod step_a2a;
pub mod step_a2b;
pub mod step_a2b2;
pub mod step_a2bii;
pub mod step_a2c;
pub mod step_a2d;
pub mod step_a2e;
pub mod step_a2f;
pub mod step_cli;
pub mod step_txn;
#[allow(unsafe_code)]
pub mod sys_access;
mod tar_header;
pub mod tar_writer;
pub mod temp;
#[cfg(test)]
pub(crate) mod testdir;
pub mod trailers;
pub mod wferr;

/// Generated from `workflow_state.py` by `rust/codegen/gen_workflow_state_tables.py`.
#[rustfmt::skip]
pub mod constants;
/// Generated from `workflow_state.py` by `rust/codegen/gen_workflow_state_tables.py`.
#[rustfmt::skip]
pub mod exception_table;
/// Generated from `workflow_fingerprint.py` by `rust/codegen/gen_workflow_fingerprint_tables.py`.
#[rustfmt::skip]
pub mod fingerprint_constants;
/// Generated from `workflow_gate_policy.py` by `rust/codegen/gen_workflow_gate_policy_tables.py`.
#[rustfmt::skip]
pub mod gate_policy_constants;
/// Generated from `workflow_protocol.py` by `rust/codegen/gen_workflow_protocol_tables.py`.
#[rustfmt::skip]
pub mod protocol_constants;
/// Generated from the live module `workflow_protocol.py` by
/// `rust/codegen/gen_workflow_protocol_catalogue.py`.
#[rustfmt::skip]
pub mod protocol_catalogue;

/// The line every binary prints for `--version`: `<crate name> <version>`.
pub fn version_line(name: &str, version: &str) -> String {
    format!("{name} {version}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line_joins_name_and_version() {
        assert_eq!(version_line("workflow", "0.0.0"), "workflow 0.0.0");
    }
}
