//! Port of `workflow_manager/installation.py`: the record a managed repository keeps.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os;
use workflow_pyvalue::value::{dumps_with, DumpOptions, Value};

use crate::pyops::{dict_of, subscript, text, type_error};
use crate::release::{provenance_of, read_json};

pub const INSTALLATION_DIR: &str = ".workflow-manager";
pub const INSTALLATION_FILE: &str = "installation.json";
pub const SCHEMA_VERSION: i64 = 1;

/// The record's `schema_version` is not the one this Manager understands.
#[derive(Clone, Debug, PartialEq)]
pub struct UnsupportedInstallationSchemaError {
    pub message: String,
    /// What the record holds.
    pub value: Value,
}

impl UnsupportedInstallationSchemaError {
    /// Whether a newer Manager wrote the record: only an integer above `SCHEMA_VERSION`.
    pub fn newer(&self) -> bool {
        // A canonical integer is above 1 unless it is negative, 0 or 1.
        matches!(&self.value, Value::Int(n) if !n.starts_with('-') && n != "0" && n != "1")
    }
}

/// Why a function of this module failed.
#[derive(Clone, Debug, PartialEq)]
pub enum InstallationError {
    /// `CorruptInstallationError`: the record exists but cannot be read as one.
    Corrupt(String),
    UnsupportedSchema(UnsupportedInstallationSchemaError),
    /// `NotInstalledError`: the target is not a managed repository.
    NotInstalled(String),
    /// Any other Python exception.
    Python(WorkflowError),
}

impl From<WorkflowError> for InstallationError {
    fn from(error: WorkflowError) -> Self {
        InstallationError::Python(error)
    }
}

type Result<T> = std::result::Result<T, InstallationError>;

/// The cause every command gives for a target that is not managed.
pub fn not_managed_text(target: &Path) -> String {
    let target = os::path_text(target);
    format!("{target} is not a managed repository (no {INSTALLATION_DIR}/{INSTALLATION_FILE})")
}

pub fn installation_path(target: &Path) -> PathBuf {
    let folder = os::py_join(target, Path::new(INSTALLATION_DIR));
    os::py_join(&folder, Path::new(INSTALLATION_FILE))
}

pub fn is_managed(target: &Path) -> bool {
    os::py_exists(&installation_path(target))
}

/// The installation record. Its values are not checked when it is read, so they are [`Value`]s.
#[derive(Clone, Debug, PartialEq)]
pub struct Installation {
    pub workflow_version: Value,
    pub profile: Value,
    pub upstream: Value,
    pub provenance: Value,
    /// Files copied from the release payload: replaced on update.
    pub managed: Vec<(String, Value)>,
    /// Files written once from a template: never replaced.
    pub generated: Vec<(String, Value)>,
    /// Files the installer contributes a section to.
    pub merged: Vec<(String, Value)>,
    pub installed_at: Value,
    pub updated_at: Value,
    /// Where the release came from; a record from before sources existed has none.
    pub source: Value,
    pub schema_version: Value,
}

impl Installation {
    /// A record with every optional field at its default.
    pub fn new(workflow_version: Value, profile: Value, upstream: Value) -> Self {
        Installation {
            workflow_version,
            profile,
            upstream,
            provenance: provenance_of(&Value::None),
            managed: Vec::new(),
            generated: Vec::new(),
            merged: Vec::new(),
            installed_at: Value::None,
            updated_at: Value::None,
            source: Value::None,
            schema_version: Value::int(SCHEMA_VERSION),
        }
    }

    /// The record in its fixed key order, every map sorted, without an absent `source`.
    pub fn to_dict(&self) -> Value {
        let sorted = |map: &[(String, Value)]| {
            let mut map = map.to_vec();
            map.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Dict(map)
        };
        let mut data = vec![
            ("schema_version", self.schema_version.clone()),
            ("workflow_version", self.workflow_version.clone()),
            ("profile", self.profile.clone()),
            ("upstream", self.upstream.clone()),
            ("provenance", self.provenance.clone()),
        ];
        if !matches!(self.source, Value::None) {
            data.push(("source", self.source.clone()));
        }
        data.extend([
            ("installed_at", self.installed_at.clone()),
            ("updated_at", self.updated_at.clone()),
            ("managed", sorted(&self.managed)),
            ("generated", sorted(&self.generated)),
            ("merged", sorted(&self.merged)),
        ]);
        let owned = data.into_iter().map(|(k, v)| (k.to_owned(), v));
        Value::Dict(owned.collect())
    }

    pub fn serialize(&self) -> Result<Vec<u8>> {
        let options = DumpOptions {
            ensure_ascii: false,
            ..DumpOptions::INDENT2
        };
        let mut out = dumps_with(&self.to_dict(), &options)?;
        out.push('\n');
        Ok(out.into_bytes())
    }

    pub fn from_dict(data: &Value) -> Result<Self> {
        if !matches!(data, Value::Dict(_)) {
            let name = data.type_name();
            let message = format!("'{name}' object has no attribute 'get'");
            return Err(WorkflowError::builtin("AttributeError", message).into());
        }
        let optional = |key: &str| data.get(key).cloned().unwrap_or(Value::None);
        let schema = optional("schema_version");
        if schema != Value::int(SCHEMA_VERSION) {
            return Err(InstallationError::UnsupportedSchema(
                UnsupportedInstallationSchemaError {
                    message: format!(
                        "unsupported installation schema_version {}; \
                         this workflow-manager understands {SCHEMA_VERSION}",
                        schema.py_repr()?
                    ),
                    value: schema,
                },
            ));
        }
        let source = optional("source");
        if !matches!(source, Value::None | Value::Dict(_)) {
            return Err(type_error("source is not an object").into());
        }
        if matches!(
            data.get("workflow_version"),
            Some(Value::List(_) | Value::Dict(_))
        ) {
            return Err(type_error("workflow_version is not a version").into());
        }
        let map = |key: &str| data.get(key).map_or(Ok(Vec::new()), dict_of);
        Ok(Installation {
            workflow_version: subscript(data, "workflow_version")?.clone(),
            profile: subscript(data, "profile")?.clone(),
            upstream: subscript(data, "upstream")?.clone(),
            provenance: provenance_of(data),
            managed: map("managed")?,
            generated: map("generated")?,
            merged: map("merged")?,
            installed_at: optional("installed_at"),
            updated_at: optional("updated_at"),
            source,
            schema_version: Value::int(SCHEMA_VERSION),
        })
    }

    /// Replaces the record by a rename, so that a reader sees the old record or the whole new
    /// one. As in Python, a failure leaves the `.tmp` file, which the next write replaces.
    pub fn write(&self, target: &Path) -> Result<PathBuf> {
        let path = installation_path(target);
        os::mkdir_parents_exist_ok(&os::py_parent(&path))?;
        let mut tmp = path.clone().into_os_string();
        tmp.push(".tmp");
        let tmp = PathBuf::from(tmp);
        os::unlink_missing_ok(&tmp)?;
        let mut out = fs::File::create_new(&tmp).map_err(|e| os::oserror(&e, Some(&tmp), None))?;
        let data = self.serialize()?;
        out.write_all(&data)
            .map_err(|e| os::oserror(&e, None, None))?;
        drop(out);
        fs::rename(&tmp, &path).map_err(|e| os::oserror(&e, Some(&tmp), Some(&path)))?;
        Ok(path)
    }

    pub fn read(target: &Path) -> Result<Self> {
        let path = installation_path(target);
        if !os::py_exists(&path) {
            return Err(InstallationError::NotInstalled(not_managed_text(target)));
        }
        let shown = os::path_text(&path);
        let unreadable = |why: &str| {
            let message = format!("the installation record at {shown} is unreadable ({why})");
            InstallationError::Corrupt(message)
        };
        let record =
            read_json(&path)
                .map_err(InstallationError::from)
                .and_then(|data| match data {
                    Value::Dict(_) => Self::from_dict(&data),
                    _ => Err(type_error("record is not a JSON object").into()),
                });
        record.map_err(|error| match error {
            InstallationError::UnsupportedSchema(error) if error.newer() => {
                let found = match text(&error.value) {
                    Ok(found) => found,
                    Err(e) => return e.into(),
                };
                InstallationError::UnsupportedSchema(UnsupportedInstallationSchemaError {
                    message: format!(
                        "the installation record at {shown} was written by a newer Manager \
                         (schema_version {found}; this one understands {SCHEMA_VERSION})"
                    ),
                    value: error.value,
                })
            }
            InstallationError::UnsupportedSchema(error) => match error.value.py_repr() {
                Ok(found) => unreadable(&format!("unsupported schema_version {found}")),
                Err(e) => e.into(),
            },
            InstallationError::Python(e) if e.is_a("IsADirectoryError") => {
                unreadable(&format!("{shown} is a directory"))
            }
            // Any other `ValueError` passes: Python's own (an integer over the digit limit, a
            // map given as a list of wrong pairs) and the port's refusal of a document.
            InstallationError::Python(e)
                if [
                    "JSONDecodeError",
                    "UnicodeDecodeError",
                    "KeyError",
                    "TypeError",
                ]
                .iter()
                .any(|class| e.is_a(class)) =>
            {
                unreadable(e.message())
            }
            other => other,
        })
    }

    /// Every path the record names.
    pub fn all_paths(&self) -> BTreeSet<&str> {
        let maps = [&self.managed, &self.generated, &self.merged];
        let entries = maps.into_iter().flatten();
        entries.map(|(path, _)| path.as_str()).collect()
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    use super::*;

    #[test]
    fn a_target_that_is_not_utf8_is_shown_with_its_surrogates() {
        let target = Path::new(OsStr::from_bytes(b"/none/\xff"));
        let expected = "/none/\\udcff is not a managed repository \
                        (no .workflow-manager/installation.json)";
        assert_eq!(
            Installation::read(target),
            Err(InstallationError::NotInstalled(expected.to_owned()))
        );
    }
}
