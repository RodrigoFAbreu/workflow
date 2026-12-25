//! Generic "how Python does it" helpers, in one place: text (`repr`, `lower`,
//! `split`, `splitlines`, the `re` character classes, UTF-8 decoding), decoded
//! JSON values (`type`, `str`, `repr`, truthiness, `==`) and POSIX path text.
//! Workflow-specific error construction lives in `wferr` / `errors`, not here.

pub mod conv;
pub mod datetime;
pub mod digest;
pub mod dumps;
pub mod gzip;
mod inflate;
pub mod ops;
pub mod os;
mod path;
pub mod posixpath;
pub mod relit;
pub(crate) mod rmtree;
pub mod setorder;
pub mod shutil;
pub mod tarfile;
mod text;
mod value;

pub use path::{posix_join, py_path_join, py_path_str};
pub use text::*;
pub use value::*;
