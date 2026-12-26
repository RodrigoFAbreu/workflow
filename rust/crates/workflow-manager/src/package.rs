//! Port of `workflow_manager/package.py`: checking and unpacking a release package. Building one
//! is not ported.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, DirBuilder, File};
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os::{self, str_units};
use workflow_core::pyfmt::{py_repr_bytes, py_repr_code_points, py_repr_str};
use workflow_core::pyjson::{LoadsBytesError, LoadsError};
use workflow_core::temp::{self, py_abspath};
use workflow_pyvalue::value::{loads_bytes, Value};

use crate::pyops::{iterate, subscript, text, truthy};
use crate::release::{sha256, Release, ReleaseError, ReleaseIntegrityError};
use crate::tar::{TarFault, TarFile};

pub const SUMS_NAME: &str = "SHA256SUMS";
pub const MANIFEST_NAME: &str = "manifest.json";
pub const DIR_MODE: u32 = 0o755;
pub const EXECUTABLE_MODE: u32 = 0o755;
pub const FILE_MODE: u32 = 0o644;
/// A release is about 10 MB unpacked. Stopping here keeps a crafted archive from filling the disk.
pub const MAX_UNPACKED_BYTES: u64 = 256 * 1024 * 1024;

type Result<T> = std::result::Result<T, ReleaseError>;

pub fn archive_name(version: &str) -> String {
    format!("workflow-{version}.tar.gz")
}

pub fn manifest_asset_name(version: &str) -> String {
    format!("workflow-{version}.manifest.json")
}

pub fn top_directory(version: &str) -> String {
    format!("workflow-{version}")
}

pub fn file_sha256(path: &Path) -> Result<String> {
    let path = os::py_normalize(path);
    let data = os::read_bytes(&path).map_err(|e| e.exception(&path))?;
    Ok(sha256(&data))
}

/// `sha256sum`'s text format, one line per file, sorted by name.
pub fn sha256sums_text(files: &[PathBuf]) -> Result<String> {
    let name = |path: &PathBuf| os::py_normalize(path).file_name().map(|n| n.to_owned());
    let mut paths: Vec<_> = files
        .iter()
        // The root, `.` and a path that ends in `..`: only the last has a name in Python.
        .map(|path| match name(path) {
            Some(name) => (name.into_vec(), path),
            None if path.ends_with("..") => (b"..".to_vec(), path),
            None => (Vec::new(), path),
        })
        .collect();
    paths.sort_by_cached_key(|(name, _)| str_units(name));
    let distinct: HashSet<_> = paths.iter().map(|(name, _)| name).collect();
    if distinct.len() != paths.len() {
        let names = listed(paths.iter().map(|(name, _)| name.as_slice()));
        let message = format!("two files share a name: {names}");
        return Err(WorkflowError::builtin("ValueError", message).into());
    }
    let line = |(name, path): &(Vec<u8>, &PathBuf)| {
        Ok(format!("{}  {}\n", file_sha256(path)?, shown(name)))
    };
    paths.iter().map(line).collect()
}

fn refused(message: String) -> ReleaseError {
    ReleaseError::Integrity(ReleaseIntegrityError {
        message,
        // `extract_package` gives this kind to every refusal that has none.
        kind: Some("package"),
        version: Value::None,
        newer_manager: false,
    })
}

/// `repr` of a name whose bytes need not be UTF-8.
fn repr(name: &[u8]) -> String {
    py_repr_code_points(&str_units(name))
}

/// The name itself, a byte that is not UTF-8 as its surrogate's escape.
fn shown(name: &[u8]) -> String {
    let unit = |unit| char::from_u32(unit).map_or(format!("\\u{unit:04x}"), String::from);
    str_units(name).into_iter().map(unit).collect()
}

/// `repr` of a list of names.
fn listed<'a>(names: impl Iterator<Item = &'a [u8]>) -> String {
    let names: Vec<_> = names.map(repr).collect();
    format!("[{}]", names.join(", "))
}

/// `repr(sorted(names))`
fn sorted<'a>(names: impl Iterator<Item = &'a [u8]>) -> String {
    let mut names: Vec<_> = names.collect();
    names.sort_by_cached_key(|name| str_units(name));
    listed(names.into_iter())
}

/// `{mode:o}`
fn octal(mode: i128) -> String {
    let sign = if mode < 0 { "-" } else { "" };
    format!("{sign}{:o}", mode.unsigned_abs())
}

/// `name` split into components, refused unless it is a plain relative path.
fn relative_parts(name: &[u8]) -> Result<Vec<&[u8]>> {
    let unsafe_path = || refused(format!("unsafe path {}", repr(name)));
    if name.is_empty() || name.contains(&0) || name.contains(&b'\\') || name[0] == b'/' {
        return Err(unsafe_path());
    }
    // The first byte is no slash, so something is left.
    let end = name.iter().rposition(|byte| *byte != b'/').unwrap_or(0) + 1;
    let parts: Vec<_> = name[..end].split(|byte| *byte == b'/').collect();
    if parts.iter().any(|part| matches!(*part, b"" | b"." | b"..")) {
        return Err(unsafe_path());
    }
    Ok(parts)
}

/// `repr(exc)` of an exception from [`crate::pyops`] or the JSON reader.
fn exception_repr(error: &WorkflowError) -> String {
    match error.class() {
        // The message of a `KeyError` is the repr of its key already.
        "KeyError" => format!("KeyError({})", error.message()),
        class => format!("{class}({})", py_repr_str(error.message())),
    }
}

/// Every file the manifest lists, by location, in its order, `manifest.json` aside.
fn manifest_records(manifest: &Value) -> Result<Vec<(String, Value)>> {
    let malformed = |error| refused(format!("malformed manifest: {}", exception_repr(&error)));
    let list = |key| subscript(manifest, key).and_then(iterate);
    let mut records = list("artifacts").map_err(malformed)?;
    records.extend(list("templates").map_err(malformed)?);
    let mut seen = HashSet::new();
    let mut found = Vec::with_capacity(records.len());
    for record in records {
        let location = match subscript(&record, "location").map_err(malformed)? {
            Value::Str(location) => location.clone(),
            other => {
                let shown = other.py_repr()?;
                return Err(refused(format!("manifest location {shown} is not a path")));
            }
        };
        relative_parts(location.as_bytes())?;
        if location == MANIFEST_NAME || !seen.insert(location.clone()) {
            return Err(refused(format!("manifest lists {location} twice")));
        }
        found.push((location, record));
    }
    Ok(found)
}

fn parent_directories(records: &[(String, Value)]) -> Result<HashSet<Vec<u8>>> {
    let mut parents = HashSet::new();
    for (location, _) in records {
        let parts = relative_parts(location.as_bytes())?;
        parents.extend((1..parts.len()).map(|depth| parts[..depth].join(&b'/')));
    }
    Ok(parents)
}

fn is_executable(record: &Value) -> bool {
    record.get("executable").is_some_and(truthy)
}

fn record_mode(record: &Value) -> u32 {
    match is_executable(record) {
        true => EXECUTABLE_MODE,
        false => FILE_MODE,
    }
}

/// `tempfile.gettempdir()`. When no folder is usable, the error has no number of the system.
pub(crate) fn gettempdir() -> std::result::Result<PathBuf, WorkflowError> {
    temp::gettempdir().map_err(|error| match error.raw_os_error() {
        Some(_) => os::oserror(&error, None, None),
        None => WorkflowError::builtin("FileNotFoundError", format!("[Errno 2] {error}")),
    })
}

/// `tempfile.mkdtemp(prefix=prefix, dir=dir)`
pub(crate) fn mkdtemp(prefix: &[u8], dir: &Path) -> std::result::Result<PathBuf, WorkflowError> {
    const CHARACTERS: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789_";
    let failed = |error: &std::io::Error| os::oserror(error, None, None);
    for _ in 0..10_000 {
        let mut random = [0; 8];
        let mut source = File::open("/dev/urandom").map_err(|e| failed(&e))?;
        source.read_exact(&mut random).map_err(|e| failed(&e))?;
        let random = random.map(|byte| CHARACTERS[usize::from(byte) % CHARACTERS.len()]);
        let name = std::ffi::OsString::from_vec([prefix, &random].concat());
        let path = dir.join(name);
        refuse_nul_path(&path, Some("mkdir"))?;
        match DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return py_abspath(&path).map_err(|e| failed(&e)),
            Err(error) if os::is_exists(&error) => {}
            Err(error) => return Err(os::oserror(&error, Some(&path), None)),
        }
    }
    let message = "[Errno 17] No usable temporary directory name found";
    Err(WorkflowError::builtin("FileExistsError", message))
}

/// Extracts `archive` to `dest` and returns the release there.
///
/// Accepts only what a build could have produced: regular files and directories below the single
/// top-level `workflow-V/`, exactly the ones that the carried manifest of version `V` lists, with
/// its digests, sizes and modes. The tree is made beside `dest` and published by `rename`; a
/// failure leaves nothing behind.
pub fn extract_package(archive: &Path, dest: &Path, version: Option<&str>) -> Result<Release> {
    let (archive, dest) = (os::py_normalize(archive), os::py_normalize(dest));
    if os::py_exists(&dest) || os::py_is_symlink(&dest) {
        let message = format!("{} already exists", os::path_text(&dest));
        return Err(WorkflowError::builtin("FileExistsError", message).into());
    }
    let parent = os::py_parent(&dest);
    os::mkdir_parents_exist_ok(&parent)?;
    let bytes = dest.as_os_str().as_bytes();
    let name = bytes.rsplit(|byte| *byte == b'/').next().unwrap_or(bytes);
    let staging = mkdtemp(&[b".", name, b"."].concat(), &parent)?;
    let published = extract_and_publish(&archive, &staging, &dest, version);
    os::rmtree_ignore_errors(&staging);
    published?;
    Release::new(&dest)
}

fn extract_and_publish(
    archive: &Path,
    staging: &Path,
    dest: &Path,
    version: Option<&str>,
) -> Result<()> {
    let tree = staging.join("tree");
    os::mkdir_plain(&tree)?;
    extract_into(archive, &tree, version).map_err(|error| match error {
        ReleaseError::Python(error) if error.is_a("OSError") => {
            unreadable(archive, error.message())
        }
        error => error,
    })?;
    fs::rename(&tree, dest).map_err(|e| os::oserror(&e, Some(&tree), Some(dest)))?;
    Ok(())
}

fn unreadable(archive: &Path, reason: &str) -> ReleaseError {
    let archive = os::path_text(archive);
    refused(format!("{archive} is not a readable package: {reason}"))
}

/// What an archive holds: the names are relative to its top-level directory.
struct Contents {
    top: Vec<u8>,
    files: BTreeMap<Vec<u8>, (Vec<u8>, u32)>,
    directories: HashSet<Vec<u8>>,
}

fn read_archive(archive: &Path) -> Result<Option<Contents>> {
    let fault = |fault| match fault {
        TarFault::Unreadable(text) | TarFault::Os(text) => unreadable(archive, &text),
        TarFault::Python(error) => error.into(),
    };
    let mut found: Option<Contents> = None;
    let mut unpacked = 0i128;
    let mut tar = TarFile::open(archive).map_err(fault)?;
    while let Some(member) = tar.next().map_err(fault)? {
        let parts = relative_parts(&member.name)?;
        let name = || repr(&member.name);
        let contents = found.get_or_insert_with(|| Contents {
            top: parts[0].to_vec(),
            files: BTreeMap::new(),
            directories: HashSet::new(),
        });
        if parts[0] != contents.top {
            return Err(refused(format!(
                "member {} lies outside the top-level directory {}/",
                name(),
                shown(&contents.top)
            )));
        }
        let relative = parts[1..].join(&b'/');
        if contents.files.contains_key(&relative) || contents.directories.contains(&relative) {
            return Err(refused(format!("duplicate member {}", name())));
        }
        if member.is_dir() {
            if member.mode != i128::from(DIR_MODE) {
                let mode = octal(member.mode);
                return Err(refused(format!("directory {} has mode {mode}", name())));
            }
            contents.directories.insert(relative);
            continue;
        }
        if !matches!(member.kind, b'0' | 0) {
            let message = format!("member {} is not a regular file or directory", name());
            return Err(refused(message));
        }
        if relative.is_empty() {
            return Err(refused(format!("top-level member {} is a file", name())));
        }
        let mode = [FILE_MODE, EXECUTABLE_MODE]
            .into_iter()
            .find(|mode| i128::from(*mode) == member.mode)
            .ok_or_else(|| refused(format!("file {} has mode {}", name(), octal(member.mode))))?;
        unpacked = unpacked.saturating_add(member.size);
        if unpacked > i128::from(MAX_UNPACKED_BYTES) {
            let message = format!("package unpacks to more than {MAX_UNPACKED_BYTES} bytes");
            return Err(refused(message));
        }
        let data = tar.contents(&member).map_err(fault)?;
        if data.len() as i128 != member.size {
            return Err(refused(format!("member {} is truncated", name())));
        }
        contents.files.insert(relative, (data, mode));
    }
    Ok(found)
}

/// `json.loads(data)`; the error of a document that is not JSON is the repr of its exception.
fn read_manifest(data: &[u8]) -> Result<std::result::Result<Value, String>> {
    // The exception holds what the codec saw, and `utf-8-sig` takes the mark away first.
    let data_seen = data.strip_prefix(b"\xef\xbb\xbf").unwrap_or(data);
    let undecodable = |codec: &str, start: usize, end: usize, reason: &str| {
        let data = py_repr_bytes(data_seen);
        let reason = py_repr_str(reason);
        format!("UnicodeDecodeError('{codec}', {data}, {start}, {end}, {reason})")
    };
    Ok(Err(match loads_bytes(data) {
        Ok(manifest) => return Ok(Ok(manifest)),
        // Python reads such a document.
        Err(LoadsBytesError::Loads(e @ LoadsError::OutOfDomain(_))) => {
            return Err(WorkflowError::from_loads_error(&e).into())
        }
        Err(LoadsBytesError::Loads(e)) => exception_repr(&WorkflowError::from_loads_error(&e)),
        Err(LoadsBytesError::Unicode(e)) => undecodable("utf-8", e.start, e.end, e.reason),
        Err(LoadsBytesError::Codec(e)) => undecodable(e.codec, e.start, e.end, e.reason),
    }))
}

/// `_extract_into`: checks the whole archive, then writes its files to `tree`.
fn extract_into(archive: &Path, tree: &Path, version: Option<&str>) -> Result<()> {
    let contents = read_archive(archive)?;
    let archive = os::path_text(archive);
    let Some(Contents {
        top,
        files,
        directories,
    }) = contents
    else {
        return Err(refused(format!("{archive} is empty")));
    };
    let Some((manifest, manifest_mode)) = files.get(MANIFEST_NAME.as_bytes()) else {
        return Err(refused(format!("{archive} carries no {MANIFEST_NAME}")));
    };
    let malformed = |repr| refused(format!("{archive} carries a malformed manifest: {repr}"));
    let manifest = read_manifest(manifest)?.map_err(malformed)?;
    let manifest_version =
        subscript(&manifest, "workflow_version").map_err(|e| malformed(exception_repr(&e)))?;
    if let Some(version) = version {
        if *manifest_version != Value::Str(version.to_owned()) {
            return Err(refused(format!(
                "{archive} carries release {}, not {}",
                manifest_version.py_repr()?,
                py_repr_str(version)
            )));
        }
    }
    let expected_top = top_directory(&text(manifest_version)?);
    if top != expected_top.as_bytes() {
        return Err(refused(format!(
            "{archive}'s top-level directory is {}/, expected {expected_top}/",
            shown(&top)
        )));
    }
    if *manifest_mode != FILE_MODE {
        let message = format!("{MANIFEST_NAME} has mode {manifest_mode:o}");
        return Err(refused(message));
    }

    let records = manifest_records(&manifest)?;
    let locations = records.iter().map(|(location, _)| location.as_str());
    let expected: HashSet<_> = locations
        .chain([MANIFEST_NAME])
        .map(str::as_bytes)
        .collect();
    let extra: Vec<_> = files.keys().map(Vec::as_slice).collect();
    let extra: Vec<_> = extra
        .into_iter()
        .filter(|n| !expected.contains(n))
        .collect();
    let missing: Vec<_> = expected
        .iter()
        .filter(|n| !files.contains_key(**n))
        .collect();
    if !extra.is_empty() || !missing.is_empty() {
        return Err(refused(format!(
            "{archive}'s files differ from its manifest: extra {}, missing {}",
            sorted(extra.into_iter()),
            sorted(missing.into_iter().copied())
        )));
    }
    let parents = parent_directories(&records)?;
    let stray: Vec<_> = directories
        .iter()
        .map(Vec::as_slice)
        .filter(|name| !name.is_empty() && !parents.contains(*name))
        .collect();
    if !stray.is_empty() {
        let stray = sorted(stray.into_iter());
        let message = format!("{archive} carries unexpected directories {stray}");
        return Err(refused(message));
    }
    for (location, record) in &records {
        let (data, mode) = &files[location.as_bytes()];
        if *subscript(record, "sha256")? != Value::Str(sha256(data))
            || *subscript(record, "size")? != Value::int(data.len() as i64)
        {
            let message = format!("{location} does not match its manifest entry");
            return Err(refused(message));
        }
        if *mode != record_mode(record) {
            let wanted = if is_executable(record) { "" } else { "not " };
            return Err(refused(format!(
                "{location} has mode {mode:o}, its manifest says {wanted}executable"
            )));
        }
    }

    let place = |name: &[u8]| os::py_join(tree, Path::new(std::ffi::OsStr::from_bytes(name)));
    // Every name is a manifest location now, and UTF-8, so the map's order is Python's.
    for (name, (data, mode)) in &files {
        let path = place(name);
        os::mkdir_parents_exist_ok(&os::py_parent(&path))?;
        os::write_bytes(&path, data)?;
        fs::set_permissions(&path, fs::Permissions::from_mode(*mode))
            .map_err(|e| os::oserror(&e, Some(&path), None))?;
    }
    for name in &directories {
        os::mkdir_parents_exist_ok(&place(name))?;
    }
    let problems = Release::new(tree)?.verify()?;
    if !problems.is_empty() {
        let problems = problems.join("; ");
        let message = format!("extracted release fails verification: {problems}");
        return Err(refused(message));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No case can hold such a message: Python's has lone surrogates.
    #[test]
    fn a_name_that_is_not_utf_8_is_shown_escaped() {
        assert_eq!(shown(b"w\xff/\xc3\xa9"), "w\\udcff/\u{e9}");
        assert_eq!(repr(b"w\xff/\xc3\xa9'"), "\"w\\udcff/\u{e9}'\"");
    }
}
