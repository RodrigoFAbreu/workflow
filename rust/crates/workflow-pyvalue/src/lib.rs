//! Python's JSON values, and its number formatting and arithmetic, with exact integers and floats.
//!
//! The Workflow Manager and the Workflow Controller share it. `workflow-core` refuses floats
//! (D-008), so its own value type cannot hold their documents.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod pynum;
pub mod value;
