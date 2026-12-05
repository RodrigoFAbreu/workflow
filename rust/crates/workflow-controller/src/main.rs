//! The `workflow-controller` binary (placeholder of the Rust port): prints its name and version.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

fn main() {
    println!(
        "{}",
        workflow_core::version_line(env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
    );
}
