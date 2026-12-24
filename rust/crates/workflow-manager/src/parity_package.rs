//! The parity shim's operations for `package`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::os::{path_text, py_is_file, py_join, py_path_sort_key, py_rglob_star};
use workflow_pyvalue::value::Value;

use crate::package;
use crate::parity_ops::{BadRequest, Op, Outcome};
use crate::release::{Release, ReleaseError};

pub(crate) const OPS: &[(&str, Op)] = &[
    ("package.constants", |_| Ok(Outcome::Value(constants()))),
    ("package.names", |args| {
        let version = string(args.required(0, "version")?)?;
        let names = [
            package::archive_name(version),
            package::manifest_asset_name(version),
            package::top_directory(version),
        ];
        Ok(Outcome::Value(Value::List(names.map(Value::Str).into())))
    }),
    ("package.file_sha256", |args| {
        let path = Path::new(string(args.required(0, "path")?)?);
        Ok(outcome(package::file_sha256(path).map(Value::Str)))
    }),
    ("package.sha256sums_text", |args| {
        let Value::List(files) = args.required(0, "files")? else {
            return Err(BadRequest("files must be a list".to_owned()));
        };
        let files: Result<Vec<_>, _> = files.iter().map(|f| string(f).map(PathBuf::from)).collect();
        let text = package::sha256sums_text(&files?);
        Ok(outcome(text.map(Value::Str)))
    }),
    ("package.extract", |args| {
        let archive = Path::new(string(args.required(0, "archive")?)?);
        let dest = Path::new(string(args.required(1, "dest")?)?);
        let version = args.optional(2, "version");
        let version = version.filter(|value| **value != Value::None);
        let version = version.map(string).transpose()?;
        let release = package::extract_package(archive, dest, version);
        Ok(outcome(release.map(described)))
    }),
];

fn constants() -> Value {
    let int = |mode: u32| Value::int(i64::from(mode));
    dict([
        ("SUMS_NAME", Value::Str(package::SUMS_NAME.to_owned())),
        (
            "MANIFEST_NAME",
            Value::Str(package::MANIFEST_NAME.to_owned()),
        ),
        ("DIR_MODE", int(package::DIR_MODE)),
        ("EXECUTABLE_MODE", int(package::EXECUTABLE_MODE)),
        ("FILE_MODE", int(package::FILE_MODE)),
        (
            "MAX_UNPACKED_BYTES",
            Value::int(package::MAX_UNPACKED_BYTES as i64),
        ),
    ])
}

/// The release, and the mode of each of its files: the harness records only whether one is
/// executable. A directory's mode depends on the umask.
fn described(release: Release) -> Value {
    let mut entries = py_rglob_star(&release.root);
    entries.sort_by_cached_key(|entry| py_path_sort_key(entry));
    let mode = |entry: &PathBuf| {
        let path = py_join(&release.root, entry);
        let mode = fs::metadata(&path).ok()?.permissions().mode() & 0o7777;
        let file = py_is_file(&path).then(|| path_text(entry));
        file.map(|name| (name, Value::int(i64::from(mode))))
    };
    dict([
        ("root", Value::Str(path_text(&release.root))),
        ("version", release.version.clone()),
        (
            "modes",
            Value::Dict(entries.iter().filter_map(mode).collect()),
        ),
    ])
}

fn string(value: &Value) -> Result<&str, BadRequest> {
    match value {
        Value::Str(text) => Ok(text),
        _ => Err(BadRequest("an argument must be a string".to_owned())),
    }
}

fn dict<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(fields.map(|(name, value)| (name.to_owned(), value)).into())
}

fn outcome(result: Result<Value, ReleaseError>) -> Outcome {
    match result {
        Ok(value) => Outcome::Value(value),
        Err(ReleaseError::Python(error)) => Outcome::Exception {
            class: error.class().to_owned(),
            message: error.message().to_owned(),
        },
        Err(ReleaseError::Integrity(error)) => {
            let kind = error.kind.map(|kind| Value::Str(kind.to_owned()));
            Outcome::Refusal {
                class: "ReleaseIntegrityError".to_owned(),
                message: error.message,
                fields: vec![
                    ("kind".to_owned(), kind.unwrap_or(Value::None)),
                    ("version".to_owned(), error.version),
                    ("newer_manager".to_owned(), Value::Bool(error.newer_manager)),
                ],
            }
        }
    }
}
