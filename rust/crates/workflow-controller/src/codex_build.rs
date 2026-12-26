//! Port of `controller/codex_build.py`: which build of Codex may be used.
//!
//! An npm install of Codex is more than one file: the launcher `codex` is a link to a script that runs
//! the native program of another package. [`build_digest`] covers every file of the launcher's package
//! and of each optional package that Node finds for it, so two builds with one digest have the same
//! bytes. An install that it cannot cover has no digest. The builds that an operator verified are
//! recorded by digest in `<runtime root>/verified-codex-builds.json`.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    py_exists, py_is_file, py_join, py_normalize, py_parent, py_realpath, read_text, str_units,
};
use workflow_core::pyfmt::py_split_ws;
use workflow_core::sys_access::executable;

use crate::build_record::{self, BuildRecord};
use crate::codex_sandbox::package_root;
use crate::review::sha256_file;
use crate::runtime::{name_of, scandir, Raised};
use crate::value::{loads, Value};

pub use crate::build_record::Builds;

/// The first line of what is hashed. It changes with the form of the listing, so that an old digest
/// never matches a new listing.
pub const DIGEST_VERSION: &str = "codex-build-digest-v1";
/// A build with more entries has no digest.
pub const MAX_ENTRIES: usize = 20000;
/// The names of the record and of its lock in the runtime root.
pub const RECORD_NAME: &str = "verified-codex-builds.json";
pub const LOCK_NAME: &str = "verified-codex-builds.lock";
pub const SCHEMA_VERSION: i64 = build_record::SCHEMA_VERSION;

const RECORD: BuildRecord = BuildRecord {
    name: RECORD_NAME,
    lock: LOCK_NAME,
};

/// The lines of the listing that is hashed, each with the name that it is sorted by.
#[derive(Default)]
struct Listing(Vec<(Vec<u8>, Vec<u8>)>);

impl Listing {
    /// Adds the line `NAME\0KIND\0CONTENT\n`.
    fn add(&mut self, name: Vec<u8>, kind: &str, content: &[u8]) {
        let line = [
            &name,
            b"\0" as &[u8],
            kind.as_bytes(),
            b"\0",
            content,
            b"\n",
        ]
        .concat();
        self.0.push((name, line));
    }

    fn add_file(&mut self, name: Vec<u8>, path: &Path, info: &Metadata) -> Option<()> {
        let is_executable = info.permissions().mode() & 0o111 != 0;
        let digest = sha256_file(path)?;
        self.add(
            name,
            if is_executable { "x" } else { "-" },
            digest.as_bytes(),
        );
        Some(())
    }

    /// Adds every file and link below `root`; the names start with `label`. There is no digest with
    /// another kind of file, nor with a link out of `root` that does not lead to one of `packages`.
    fn add_folder(
        &mut self,
        root: &Path,
        label: &str,
        packages: &BTreeSet<&PathBuf>,
    ) -> Option<()> {
        let mut folders = vec![(label.as_bytes().to_vec(), root.to_owned())];
        while let Some((prefix, folder)) = folders.pop() {
            for (name, kind) in scandir(&folder).ok()? {
                let path = folder.join(&name);
                let mut name = [&prefix, name.as_bytes()].concat();
                if kind.is_dir() {
                    name.push(b'/');
                    folders.push((name, path));
                    continue;
                }
                if self.0.len() >= MAX_ENTRIES {
                    return None;
                }
                if kind.is_symlink() {
                    let real = py_realpath(&path).ok()?;
                    if !real.starts_with(root) && !packages.contains(&real) {
                        return None;
                    }
                    let target = fs::read_link(&path).ok()?;
                    self.add(name, "L", target.as_os_str().as_bytes());
                    continue;
                }
                let info = fs::symlink_metadata(&path).ok()?;
                if !kind.is_file() {
                    return None;
                }
                self.add_file(name, &path, &info)?;
            }
        }
        Some(())
    }

    fn digest(mut self) -> String {
        // Python sorts by code point, with a byte that is not UTF-8 as its lone surrogate. Two packages
        // can give the same name, and then the order in which they were added counts.
        self.0.sort_by_cached_key(|(name, _)| str_units(name));
        let mut listing = format!("{DIGEST_VERSION}\n").into_bytes();
        listing.extend(self.0.into_iter().flat_map(|(_, line)| line));
        sha256_hex(&listing)
    }
}

/// The words of the `#!` line of `path`, `None` for a file without one.
fn script_words(path: &Path) -> io::Result<Option<Vec<String>>> {
    let mut first = Vec::new();
    BufReader::new(File::open(path)?.take(512)).read_until(b'\n', &mut first)?;
    let line = first.strip_prefix(b"#!").map(String::from_utf8_lossy);
    Ok(line.map(|line| py_split_ws(&line).into_iter().map(str::to_owned).collect()))
}

/// Whether a launch can run the file: `env` goes past one that is not executable.
pub(crate) fn is_program(path: &Path) -> bool {
    py_is_file(path) && executable(path).unwrap_or(false)
}

/// The interpreter of a `#!` line, links resolved, found as the launch of `launcher` finds it.
fn interpreter(launcher: &Path, words: &[String], system_path: &str) -> Option<PathBuf> {
    let first = words.first()?;
    let found = if first.ends_with("/env") {
        let name = words.get(1).filter(|name| !name.starts_with('-'))?;
        let system = system_path.split(':').filter(|folder| !folder.is_empty());
        let folders = std::iter::once(py_parent(&py_normalize(launcher)));
        let mut candidates = folders
            .chain(system.map(PathBuf::from))
            .map(|folder| py_join(&folder, Path::new(name)));
        candidates.find(|path| is_program(path))?
    } else {
        Some(py_normalize(Path::new(first))).filter(|path| is_program(path))?
    };
    py_realpath(&found).ok()
}

/// Whether Node looks for a package of this name in its folders.
fn is_package_name(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('/') && !name.split('/').any(|part| part == "..")
}

/// Where Node finds the package `name` for a script in the folder `start`: in `node_modules` of the
/// folder or of one above it, else in the global folder of the interpreter.
fn find_package(name: &str, start: &Path, interpreter: Option<&Path>) -> Option<PathBuf> {
    let modules = OsStr::new("node_modules");
    let above = start.ancestors();
    let above = above.filter(|folder| folder.file_name() != Some(modules));
    let global = interpreter.map(|program| py_parent(&py_parent(program)).join("lib/node"));
    let mut candidates = above
        .map(|folder| folder.join(modules))
        .chain(global)
        .map(|folder| py_join(&folder, Path::new(name)));
    candidates.find(|package| py_is_file(&package.join("package.json")))
}

/// The root of the npm package that holds the program `entry`.
fn npm_package(entry: &Path) -> Option<PathBuf> {
    let modules = entry.ancestors().skip(1);
    let mut modules = modules.filter(|folder| folder.file_name() == Some("node_modules".as_ref()));
    let modules = modules.next()?;
    // It is a folder below `modules`, or the program's own.
    let root = package_root(entry);
    (root != modules && py_is_file(&root.join("package.json"))).then_some(root)
}

/// Lists the package `root` and the optional packages that it finds.
fn list_package(
    root: &Path,
    entry: &Path,
    interpreter: Option<&Path>,
    listing: &mut Listing,
) -> Option<()> {
    let manifest = read_text(&root.join("package.json")).ok()?;
    let manifest = loads(&manifest).ok()?;
    if !matches!(manifest, Value::Dict(_)) {
        return None;
    }
    let declared = |key: &str| manifest.get(key).filter(|value| value.truthy());
    if declared("dependencies").is_some() || declared("peerDependencies").is_some() {
        return None;
    }
    let mut names: Vec<&str> = match declared("optionalDependencies") {
        None => Vec::new(),
        Some(Value::Dict(items)) => items.iter().map(|(name, _)| name.as_str()).collect(),
        Some(_) => return None,
    };
    names.sort_unstable();
    let start = py_parent(entry);
    let mut found = Vec::new();
    for name in names {
        if !is_package_name(name) {
            return None;
        }
        if let Some(package) = find_package(name, &start, interpreter) {
            found.push((name, py_realpath(&package).ok()?));
        }
    }
    let packages = found.iter().map(|(_, package)| package).collect();
    listing.add_folder(root, "", &packages)?;
    for (name, package) in &found {
        listing.add_folder(package, &format!("dep:{name}/"), &packages)?;
    }
    Some(())
}

/// The digest of every file that a launch of `binary` can run as Codex. `binary` is the path of the
/// launcher, with a link kept, and `system_path` the `PATH` of the launch after the launcher's folder.
/// `None` when the install cannot be covered: a file that cannot be read, a dependency that is not
/// optional, an interpreter that is not found, and so on.
pub fn build_digest(binary: &Path, system_path: &str) -> Option<String> {
    let entry = py_realpath(binary).ok()?;
    if !py_is_file(&entry) {
        return None;
    }
    let words = script_words(&entry).ok()?;
    let mut listing = Listing::default();
    match (npm_package(&entry), words) {
        // What a script outside of a package runs is not known.
        (None, Some(_)) => return None,
        (None, None) => {
            let info = fs::metadata(&entry).ok()?;
            let name = OsString::into_encoded_bytes(name_of(&entry));
            listing.add_file(name, &entry, &info)?;
        }
        (Some(root), words) => {
            let program = match &words {
                Some(words) => Some(interpreter(binary, words, system_path)?),
                None => None,
            };
            list_package(&root, &entry, program.as_deref(), &mut listing)?;
        }
    }
    Some(listing.digest())
}

/// The recorded builds, and why a record that exists was ignored. An ignored record is empty.
pub fn read_verified(runtime_root: &Path) -> Result<(Builds, Option<String>), Raised> {
    RECORD.read(runtime_root)
}

/// Adds `digest` to the record under the record's lock, so that no concurrent run loses an entry. A
/// record that is a link is an `OSError`, and nothing is written. One that cannot be trusted is
/// replaced by one that holds only the new entry.
pub fn record_verified(
    runtime_root: &Path,
    digest: &str,
    entry: Vec<(String, Value)>,
) -> Result<PathBuf, Raised> {
    RECORD.add(runtime_root, digest, entry)
}

/// The answer of [`is_verified`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Verified {
    pub digest: Option<String>,
    /// Why the build is not verified.
    pub reason: Option<String>,
}

impl Verified {
    pub fn ok(&self) -> bool {
        self.reason.is_none()
    }
}

/// Whether the build of `binary` was verified: a record that can be trusted has its digest, which is
/// computed anew. Nothing is written or started.
pub fn is_verified(
    runtime_root: &Path,
    binary: &Path,
    system_path: &str,
) -> Result<Verified, Raised> {
    let Some(digest) = build_digest(binary, system_path) else {
        return Ok(Verified {
            digest: None,
            reason: Some("the Codex build cannot be bound to a digest".to_owned()),
        });
    };
    let (builds, note) = read_verified(runtime_root)?;
    let reason = if note.is_some() {
        note
    } else if !py_exists(&RECORD.path(runtime_root)?) {
        Some(format!("no {RECORD_NAME} record exists"))
    } else if !builds.iter().any(|(known, _)| *known == digest) {
        Some("this build's digest is not recorded".to_owned())
    } else {
        None
    };
    Ok(Verified {
        digest: Some(digest),
        reason,
    })
}
