//! The record of the builds of one harness that an operator verified, a file in the runtime root. That
//! of Claude and that of Codex have the same form.
//!
//! It must be a regular file of this user that nobody else can write, and it is never read or written
//! through a link. A record that cannot be trusted counts as empty, and the caller is told why.

use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{py_join, py_realpath};
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_str};

use crate::runtime::{self, evidence, Raised};
use crate::value::{loads, Value};

pub(crate) const SCHEMA_VERSION: i64 = 1;

/// The entry of each recorded digest, in the order of the record.
pub type Builds = Vec<(String, Value)>;

/// The names of the record and of its lock in the runtime root.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BuildRecord {
    pub(crate) name: &'static str,
    pub(crate) lock: &'static str,
}

fn is_digest(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl BuildRecord {
    pub(crate) fn path(&self, runtime_root: &Path) -> Result<PathBuf, WorkflowError> {
        Ok(py_join(&py_realpath(runtime_root)?, Path::new(self.name)))
    }

    /// The recorded builds, and why a record that exists was ignored. An ignored record is empty.
    pub(crate) fn read(&self, runtime_root: &Path) -> Result<(Builds, Option<String>), Raised> {
        let ignored = |why: String| {
            let note = format!("{} was ignored: {why}", self.name);
            (Builds::new(), Some(note))
        };
        let data = match runtime::read_owned_file(&self.path(runtime_root)?) {
            Ok(data) => data,
            Err(error) if error.is_a("FileNotFoundError") => return Ok((Builds::new(), None)),
            Err(error) if error.is_a("OSError") => return Ok(ignored(error.to_string())),
            Err(error) => return Err(error),
        };
        let record = decode_utf8_strict(&data).map_err(|error| error.to_string());
        let record =
            record.and_then(|text| loads(&text).map_err(|error| error.message().to_owned()));
        let record = match record {
            Ok(record) => record,
            Err(error) => return Ok(ignored(format!("it is not valid JSON ({error})"))),
        };
        let versioned = record.get("schema_version") == Some(&Value::int(SCHEMA_VERSION));
        let builds = match record.get("builds") {
            Some(Value::Dict(builds)) if versioned => builds,
            _ => {
                let why = format!("it is not a schema_version {SCHEMA_VERSION} record");
                return Ok(ignored(why));
            }
        };
        let sound = |(digest, entry): &(String, Value)| {
            is_digest(digest) && matches!(entry, Value::Dict(_))
        };
        if !builds.iter().all(sound) {
            let why = "an entry is not a SHA-256 digest with an object";
            return Ok(ignored(why.to_owned()));
        }
        Ok((builds.clone(), None))
    }

    /// Adds `digest` to the record under the record's lock, so that no concurrent run loses an entry.
    /// A record that is a link is an `OSError`, and nothing is written. One that cannot be trusted is
    /// replaced by one that holds only the new entry.
    pub(crate) fn add(
        &self,
        runtime_root: &Path,
        digest: &str,
        entry: Vec<(String, Value)>,
    ) -> Result<PathBuf, Raised> {
        if !is_digest(digest) {
            let message = format!("not a SHA-256 digest: {}", py_repr_str(digest));
            return Err(WorkflowError::builtin("ValueError", message).into());
        }
        let _lock = runtime::builds_lock(runtime_root, self.lock)?;
        let (mut builds, _) = self.read(runtime_root)?;
        let entry = Value::Dict(entry);
        match builds.iter_mut().find(|(known, _)| known == digest) {
            Some((_, known)) => *known = entry,
            None => builds.push((digest.to_owned(), entry)),
        }
        let record = Value::Dict(evidence(vec![
            ("schema_version", Value::int(SCHEMA_VERSION)),
            ("builds", Value::Dict(builds)),
        ]));
        runtime::write_private_json_nofollow(runtime_root, self.name, &record)
    }
}
