//! Port of `controller/buildinfo.py`: the schema, digest and tag rules of
//! `controller/BUILD_INFO.json`, which exists only inside a built package.
//!
//! [`compute_package_digest`] is not `identity::compute_tree_digest`: an installer may change mode
//! bits, so it ignores them, and it leaves out the build info file itself.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    oserror, py_is_symlink, py_join, py_normalize, read_bytes, str_units, walk_scan,
};
use workflow_core::pyfmt::{py_repr_list, py_repr_str};

use crate::value::{dumps, Value};
use crate::version::{is_semver, value_error};

type Result<T> = std::result::Result<T, WorkflowError>;

pub const BUILD_INFO_NAME: &str = "BUILD_INFO.json";
pub const BUILD_INFO_SCHEMA_VERSION: i64 = 1;
pub const PACKAGE_NAME: &str = "workflow-controller";

pub const BUILD_ORIGIN_RELEASE: &str = "release";
pub const BUILD_ORIGIN_LOCAL: &str = "local";
pub const BUILD_ORIGINS: [&str; 2] = [BUILD_ORIGIN_RELEASE, BUILD_ORIGIN_LOCAL];

const FIELDS: [&str; 8] = [
    "schema_version",
    "name",
    "version",
    "source_commit",
    "source_dirty",
    "package_digest",
    "build_origin",
    "release_tag",
];

/// A validated `BUILD_INFO.json`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildInfo {
    pub schema_version: i64,
    pub name: String,
    pub version: String,
    /// `None` together with `source_dirty`: the provenance is unknown.
    pub source_commit: Option<String>,
    pub source_dirty: Option<bool>,
    pub package_digest: String,
    pub build_origin: String,
    pub release_tag: Option<String>,
}

impl BuildInfo {
    /// `to_dict()`, in field order.
    pub fn to_dict(&self) -> Vec<(String, Value)> {
        let text = |text: &String| Value::Str(text.clone());
        let optional = |value: &Option<String>| value.as_ref().map_or(Value::None, text);
        let values = [
            Value::int(self.schema_version),
            text(&self.name),
            text(&self.version),
            optional(&self.source_commit),
            self.source_dirty.map_or(Value::None, Value::Bool),
            text(&self.package_digest),
            text(&self.build_origin),
            optional(&self.release_tag),
        ];
        let names = FIELDS.iter().map(|name| (*name).to_owned());
        names.zip(values).collect()
    }
}

/// `v<version>`.
pub fn tag_for_version(version: &str) -> Result<String> {
    if !is_semver(version) {
        return Err(value_error(format!(
            "version {} is not MAJOR.MINOR.PATCH",
            py_repr_str(version)
        )));
    }
    Ok(format!("v{version}"))
}

/// The version that a release tag names.
pub fn version_for_tag(tag: &str) -> Result<String> {
    match tag.strip_prefix('v').filter(|version| is_semver(version)) {
        Some(version) => Ok(version.to_owned()),
        None => Err(value_error(format!(
            "tag {} is not vMAJOR.MINOR.PATCH",
            py_repr_str(tag)
        ))),
    }
}

/// SHA-256 of the canonical JSON of a dict whose keys are paths, given with the JSON of each
/// value. A byte that is not UTF-8 is escaped as the lone surrogate that Python has for it, which a
/// [`Value`] cannot hold.
pub(crate) fn digest_of_paths(entries: &[(PathBuf, String)]) -> Result<String> {
    let mut sorted = BTreeMap::new();
    for (path, value) in entries {
        let path = path.as_os_str().as_bytes();
        let mut key = String::new();
        for chunk in path.utf8_chunks() {
            let quoted = dumps(&Value::Str(chunk.valid().to_owned()))?;
            key.push_str(&quoted[1..quoted.len() - 1]);
            for byte in chunk.invalid() {
                key.push_str(&format!("\\udc{byte:02x}"));
            }
        }
        sorted.insert(str_units(path), format!("\"{key}\":{value}"));
    }
    let members: Vec<String> = sorted.into_values().collect();
    Ok(sha256_hex(format!("{{{}}}", members.join(",")).as_bytes()))
}

/// SHA-256 over the canonical JSON of `{relative path: sha256 of the bytes}` for every regular file
/// below `package_dir`, without the root's `BUILD_INFO.json`, `__pycache__` directories and `*.pyc`.
/// As with `os.walk`, a directory that cannot be listed counts as empty.
pub fn compute_package_digest(package_dir: &Path) -> Result<String> {
    let root = py_normalize(package_dir);
    let mut entries = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(rel_dir) = pending.pop() {
        let directory = py_join(&root, &rel_dir);
        refuse_nul_path(&directory, Some("scandir"))?;
        let Some((mut dirs, files)) = walk_scan(&directory) else {
            continue;
        };
        for name in files {
            let path = py_join(&directory, Path::new(&name));
            let rel = rel_dir.join(&name);
            if rel == Path::new(BUILD_INFO_NAME) || name.as_bytes().ends_with(b".pyc") {
                continue;
            }
            let info =
                std::fs::symlink_metadata(&path).map_err(|e| oserror(&e, Some(&path), None))?;
            if info.is_file() {
                let data = read_bytes(&path).map_err(|e| e.exception(&path))?;
                entries.push((rel, format!("\"{}\"", sha256_hex(&data))));
            }
        }
        dirs.retain(|name| name != OsStr::new("__pycache__"));
        dirs.sort_by_cached_key(|name| str_units(name.as_bytes()));
        let below = dirs.iter().rev().map(|name| rel_dir.join(name));
        pending.extend(below.filter(|rel| !py_is_symlink(&root.join(rel))));
    }
    digest_of_paths(&entries)
}

/// The digest of [`compute_package_digest`] for files that are not on disk: `entries` maps each
/// relative path to the SHA-256 hex of its bytes.
pub fn digest_of_file_hashes(entries: &[(String, String)]) -> Result<String> {
    let entries: Vec<(PathBuf, String)> = entries
        .iter()
        .map(|(path, hash)| Ok((path.into(), dumps(&Value::Str(hash.clone()))?)))
        .collect::<Result<_>>()?;
    digest_of_paths(&entries)
}

/// `[0-9a-f]{length}`, the whole text.
fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `obj` as a [`BuildInfo`], or a `ValueError` that names the first rule it breaks.
pub fn validate_build_info(obj: &Value, expected_version: &str) -> Result<BuildInfo> {
    let refuse = |message: String| Err(value_error(message));
    let Value::Dict(items) = obj else {
        return refuse(format!(
            "build info must be a JSON object, not {}",
            obj.type_name()
        ));
    };
    let schema_version = obj.get("schema_version").unwrap_or(&Value::None);
    // Not `==`: `True` and `1.0` are equal to 1.
    if !matches!(schema_version, Value::Int(n) if *n == BUILD_INFO_SCHEMA_VERSION.to_string()) {
        return refuse(format!(
            "unknown build info schema_version {}",
            schema_version.py_repr()?
        ));
    }
    let names = |names: &mut dyn Iterator<Item = &str>| {
        let mut names: Vec<String> = names.map(ToOwned::to_owned).collect();
        names.sort();
        names
    };
    let missing = names(&mut FIELDS.into_iter().filter(|name| obj.get(name).is_none()));
    let extra = names(
        &mut items
            .iter()
            .map(|(key, _)| key.as_str())
            .filter(|key| !FIELDS.contains(key)),
    );
    if !missing.is_empty() || !extra.is_empty() {
        return refuse(format!(
            "build info fields are wrong (missing {}, unexpected {})",
            py_repr_list(&missing),
            py_repr_list(&extra)
        ));
    }
    let field = |name: &str| obj.get(name).unwrap_or(&Value::None);
    let text = |name: &str| match field(name) {
        Value::Str(text) => Some(text.as_str()),
        _ => None,
    };

    if text("name") != Some(PACKAGE_NAME) {
        return refuse(format!(
            "build info name {} is not {}",
            field("name").py_repr()?,
            py_repr_str(PACKAGE_NAME)
        ));
    }
    let Some(version) = text("version").filter(|version| is_semver(version)) else {
        return refuse(format!(
            "build info version {} is not MAJOR.MINOR.PATCH",
            field("version").py_repr()?
        ));
    };
    if version != expected_version {
        return refuse(format!(
            "build info version {} does not match {}",
            py_repr_str(version),
            py_repr_str(expected_version)
        ));
    }

    let source_commit = match field("source_commit") {
        Value::None => None,
        Value::Str(commit) if is_hex(commit, 40) => Some(commit.clone()),
        other => {
            return refuse(format!(
                "build info source_commit {} is not null or a 40-hex commit",
                other.py_repr()?
            ))
        }
    };
    let source_dirty = match field("source_dirty") {
        Value::None => None,
        Value::Bool(dirty) => Some(*dirty),
        other => {
            return refuse(format!(
                "build info source_dirty {} is not true, false or null",
                other.py_repr()?
            ))
        }
    };
    if source_commit.is_none() != source_dirty.is_none() {
        return refuse(
            "build info source_commit and source_dirty must be null together (unknown provenance) \
             or both known"
                .to_owned(),
        );
    }

    let Some(package_digest) = text("package_digest").filter(|digest| is_hex(digest, 64)) else {
        return refuse(format!(
            "build info package_digest {} is not a 64-hex digest",
            field("package_digest").py_repr()?
        ));
    };

    let Some(build_origin) = text("build_origin").filter(|it| BUILD_ORIGINS.contains(it)) else {
        return refuse(format!(
            "build info build_origin {} is not one of {}",
            field("build_origin").py_repr()?,
            py_repr_list(&BUILD_ORIGINS.map(ToOwned::to_owned))
        ));
    };
    let release_tag = field("release_tag");
    if build_origin == BUILD_ORIGIN_RELEASE {
        let expected = tag_for_version(version)?;
        if matches!(release_tag, Value::None) {
            return refuse("a release build must carry a release_tag".to_owned());
        }
        if text("release_tag") != Some(&expected) {
            return refuse(format!(
                "release_tag {} does not match version {} (expected {})",
                release_tag.py_repr()?,
                py_repr_str(version),
                py_repr_str(&expected)
            ));
        }
        if source_commit.is_none() {
            return refuse("a release build must record its source_commit".to_owned());
        }
        if source_dirty != Some(false) {
            return refuse("a release build must be built from a clean source tree".to_owned());
        }
    } else if !matches!(release_tag, Value::None) {
        return refuse(format!(
            "a local build must not carry a release_tag (got {})",
            release_tag.py_repr()?
        ));
    }

    Ok(BuildInfo {
        schema_version: BUILD_INFO_SCHEMA_VERSION,
        name: PACKAGE_NAME.to_owned(),
        version: version.to_owned(),
        source_commit,
        source_dirty,
        package_digest: package_digest.to_owned(),
        build_origin: build_origin.to_owned(),
        release_tag: text("release_tag").map(ToOwned::to_owned),
    })
}
