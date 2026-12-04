//! Shared code of the Rust port of the Workflow tooling.

pub mod json;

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
