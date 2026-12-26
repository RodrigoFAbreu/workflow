//! The `workflow-controller` binary: [`cli`] with the build information compiled into it.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::process::ExitCode;

use workflow_controller::binary_info::THIS_BUILD;
use workflow_controller::{cli, embed_build_information};

embed_build_information!(THIS_BUILD);

fn main() -> ExitCode {
    cli::start(&BLOCK)
}
