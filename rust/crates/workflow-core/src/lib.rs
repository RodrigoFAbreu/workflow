//! Shared code of the Rust port of the Workflow tooling.

pub mod clock;
pub(crate) mod entropy;
pub mod errors;
pub mod feedback;
pub mod fingerprint;
pub mod fingerprint_ops;
pub mod git;
pub mod ids;
pub mod json;
pub mod pyconst;
pub mod pyfmt;
pub mod pytables;
pub mod pytext;
pub mod state_reader;
pub mod temp;

/// Generated from `workflow_state.py` by `rust/codegen/gen_workflow_state_tables.py`.
#[rustfmt::skip]
pub mod constants;
/// Generated from `workflow_state.py` by `rust/codegen/gen_workflow_state_tables.py`.
#[rustfmt::skip]
pub mod exception_table;
/// Generated from `workflow_fingerprint.py` by `rust/codegen/gen_workflow_fingerprint_tables.py`.
#[rustfmt::skip]
pub mod fingerprint_constants;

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
