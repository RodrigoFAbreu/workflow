//! Platform services shared by the Rust ports of the Workflow Manager and the
//! Workflow Controller. The `workflow` binary does not use this crate.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod https;
pub mod process;
pub mod python;
