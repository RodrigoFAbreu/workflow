//! Port of `workflow_manager/source.py`: pins, release sources and the verified cache.
//!
//! The pins are the trust root. Every function here takes them as an argument; only the binary's
//! `main` names the ones it was built with, and nothing reads a pin file at run time.
//! Transfers from a URL are behind [`Transport`], which `transport.rs` implements.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Seek, Write};
use std::ops::Deref;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os;
use workflow_core::pyfmt::shutil;
use workflow_core::pyfmt::{is_space, py_lower, py_repr_list, py_repr_str, py_strip, splitlines};
use workflow_core::pyjson::{LoadsBytesError, LoadsError};
use workflow_core::temp::py_abspath;
use workflow_platform::process::{Interrupted, Interrupts};
use workflow_pyvalue::value::{dumps, loads, loads_bytes, Value};

use crate::compatibility::keyboard_interrupt;
use crate::package::{
    archive_name, extract_package, file_sha256, gettempdir, manifest_asset_name, mkdtemp,
    MANIFEST_NAME, SUMS_NAME,
};
use crate::pyops::{concatenated, require_hashable, subscript, text, truthy, type_error};
use crate::release::{
    read_json, sha256, version_key, Release, ReleaseError, ReleaseIntegrityError, VersionPart,
};
use crate::url::{host_and_port, is_loopback, quote, urlsplit};

/// The pin file that this Manager is built with. Only `main` and the parity shim name it.
pub const PUBLISHED_RELEASES: &str = include_str!("published_releases.json");
pub const PINS_SCHEMA_VERSION: i64 = 1;

pub const SOURCE_ENV: &str = "WORKFLOW_MANAGER_RELEASE_SOURCE";
pub const CACHE_ENV: &str = "WORKFLOW_MANAGER_RELEASE_CACHE";
pub const DEFAULT_SOURCE: &str =
    "https://github.com/RodrigoFAbreu/workflow/releases/download/v{version}/";
pub const PINNED_ONLY_ENV: &str = "WORKFLOW_MANAGER_PINNED_ONLY";
/// The default source's releases listing; `{repository}` comes from the pin file.
pub const GITHUB_LISTING_URL: &str =
    "https://api.github.com/repos/{repository}/releases?per_page=100";
/// A listing of exactly this many releases may be truncated (one page is read).
pub const LISTING_PAGE_SIZE: usize = 100;

pub const FETCH_TIMEOUT_SECONDS: u64 = 60;
pub const MAX_ASSET_BYTES: usize = 64 * 1024 * 1024;
pub const MAX_REDIRECTS: usize = 5;

/// Per request, and for all of one command's choosing walk.
pub const DISCOVERY_TIMEOUT_SECONDS: u64 = 8;
pub const DISCOVERY_DEADLINE_SECONDS: u64 = 20;
pub const MAX_LISTING_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_SUMS_BYTES: usize = 1024 * 1024;
pub const MAX_MANIFEST_ASSET_BYTES: usize = 16 * 1024 * 1024;

pub const COMPLETE_NAME: &str = "complete";
pub const TREE_NAME: &str = "tree";
pub const SOURCE_NAME: &str = "SOURCE";

pub const TRUST_PINNED: &str = "pinned";
pub const TRUST_DISCOVERED: &str = "discovered";
/// The [`ReleaseUnavailableError::kind`]s that mean "the bytes could not be had" (as against "they
/// were wrong"): a candidate with one of these is skipped.
pub const AVAILABILITY_KINDS: [&str; 3] = ["fetch-url", "fetch-directory", "source-response"];

/// The process's environment, or a test's.
pub type Environ<'a> = &'a dyn Fn(&str) -> Option<OsString>;

/// `--pinned-only`, else `WORKFLOW_MANAGER_PINNED_ONLY` set to a true value.
pub fn pinned_only(flag: bool, environ: Environ) -> bool {
    let value = environ(PINNED_ONLY_ENV).unwrap_or_default();
    let value = value.to_str().map(|value| py_lower(py_strip(value)));
    flag || matches!(value.as_deref(), Some("1" | "true" | "yes"))
}

/// Whether `text` is one `X.Y.Z`, the only name that may become a path or a URL.
pub fn is_strict_version(text: &str) -> bool {
    let number = |part: &str| {
        !part.is_empty()
            && part.bytes().all(|b| b.is_ascii_digit())
            && (part == "0" || !part.starts_with('0'))
    };
    text.split('.').count() == 3 && text.split('.').all(number)
}

// ------------------------------------------------------------------ failures

/// Where a name that is not a version came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Typed, or a pin lookup.
    Option,
    /// The target's installation record.
    Record,
}

/// The version has no pin, so no package of it can be installed.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseNotPublishedError {
    pub message: String,
    /// `none-pinned` (the Manager pins nothing), `unpinned` or `not-a-version`.
    pub kind: &'static str,
    pub origin: Origin,
}

/// The package could not be fetched, and nothing usable is cached.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseUnavailableError {
    pub message: String,
    /// The cause, for `advice`; `None` has no step of its own.
    pub kind: Option<&'static str>,
    /// What that step quotes: the release asked for, and the source.
    pub version: Option<String>,
    pub source: Option<String>,
}

/// A bare `update` (or `doctor`) found no usable release at or above the installed one.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseFloorError {
    pub message: String,
    /// `offline` (the source could not be read), `archive` (that of `version` could not be
    /// fetched), `manager` (`version` needs the Manager `needs`), `none-at-floor` or `pinned-only`.
    pub kind: &'static str,
    /// The floor.
    pub installed: String,
    pub version: Option<String>,
    pub needs: Option<String>,
}

/// The release's manifest says it needs a newer Manager than this one.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseIncompatibleError {
    pub message: String,
    pub version: String,
    pub needs: String,
    pub manager: Option<String>,
}

/// Discovery could not look: offline, a stalled server, a malformed or oversize listing.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveryFailure {
    pub reason: String,
    /// The shared deadline ran out.
    pub expired: bool,
}

/// Why a function of this module failed.
#[derive(Clone, Debug, PartialEq)]
pub enum SourceError {
    NotPublished(ReleaseNotPublishedError),
    Unavailable(ReleaseUnavailableError),
    Floor(ReleaseFloorError),
    Incompatible(ReleaseIncompatibleError),
    Discovery(DiscoveryFailure),
    /// `ReleaseIntegrityError`, or any other Python exception.
    Release(ReleaseError),
}

impl From<ReleaseError> for SourceError {
    fn from(error: ReleaseError) -> Self {
        SourceError::Release(error)
    }
}

impl From<WorkflowError> for SourceError {
    fn from(error: WorkflowError) -> Self {
        SourceError::Release(ReleaseError::Python(error))
    }
}

/// `str(exc)`
impl fmt::Display for SourceError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            SourceError::NotPublished(e) => &e.message,
            SourceError::Unavailable(e) => &e.message,
            SourceError::Floor(e) => &e.message,
            SourceError::Incompatible(e) => &e.message,
            SourceError::Discovery(e) => &e.reason,
            SourceError::Release(ReleaseError::Integrity(e)) => &e.message,
            SourceError::Release(ReleaseError::Python(e)) => e.message(),
        })
    }
}

impl SourceError {
    /// Whether this is one of Python's own exceptions, of class `ancestor` or below.
    pub(crate) fn is_a(&self, ancestor: &str) -> bool {
        matches!(self, SourceError::Release(ReleaseError::Python(e)) if e.is_a(ancestor))
    }

    /// `FETCH_ERRORS`: what a fetch that failed raises. A broken answer is an `HTTPException`, which
    /// is neither of the other two.
    pub(crate) fn is_of_a_fetch(&self) -> bool {
        let http = ["BadStatusLine", "IncompleteRead", "InvalidURL"];
        self.is_a("OSError") || self.is_a("ValueError") || http.iter().any(|class| self.is_a(class))
    }

    /// The same failure as a [`ReleaseUnavailableError`] when it is an `OSError`.
    fn os_error_as(self, kind: &'static str, message: impl Fn(&str) -> String) -> Self {
        match self.is_a("OSError") {
            true => unavailable(message(&self.to_string()), Some(kind)),
            false => self,
        }
    }
}

pub(crate) type Result<T> = std::result::Result<T, SourceError>;

fn integrity(message: String, kind: &'static str) -> SourceError {
    SourceError::Release(ReleaseError::Integrity(ReleaseIntegrityError {
        message,
        kind: Some(kind),
        version: Value::None,
        newer_manager: false,
    }))
}

pub(crate) fn unavailable(message: String, kind: Option<&'static str>) -> SourceError {
    SourceError::Unavailable(ReleaseUnavailableError {
        message,
        kind,
        version: None,
        source: None,
    })
}

fn discovery_failure(reason: String) -> SourceError {
    SourceError::Discovery(DiscoveryFailure {
        reason,
        expired: false,
    })
}

pub(crate) fn expired() -> SourceError {
    SourceError::Discovery(DiscoveryFailure {
        reason: "the discovery time limit passed".to_owned(),
        expired: true,
    })
}

/// The refusal of a release name that is not `X.Y.Z` (it never becomes a path).
pub fn not_a_version(version: &Value, origin: Origin) -> SourceError {
    let shown = match version.py_repr() {
        Ok(shown) => shown,
        Err(error) => return error.into(),
    };
    let message = match origin {
        Origin::Record if *version == Value::None => {
            "the installation record has no workflow_version (it is null), \
             which is not a version: a release is named X.Y.Z"
                .to_owned()
        }
        Origin::Record => format!(
            "the installation record names {shown}, which is not a version: \
             a release is named X.Y.Z"
        ),
        Origin::Option => {
            format!("release {shown} is not a version: a release is named X.Y.Z")
        }
    };
    SourceError::NotPublished(ReleaseNotPublishedError {
        message,
        kind: "not-a-version",
        origin,
    })
}

pub fn incompatible(version: &str, needs: &str, manager: Option<&str>) -> ReleaseIncompatibleError {
    let this = manager.filter(|manager| !manager.is_empty());
    ReleaseIncompatibleError {
        message: format!(
            "Workflow {version} needs workflow-manager {needs} or newer; this is {}",
            this.unwrap_or("unknown")
        ),
        version: version.to_owned(),
        needs: needs.to_owned(),
        manager: manager.map(str::to_owned),
    }
}

// ----------------------------------------------------------------------- log

static STDERR_LOST: AtomicBool = AtomicBool::new(false);

/// `print(text, file=sys.stderr)`: a line that cannot be written raises, and Python then ends
/// with status 120 whatever comes after it ([`stderr_lost`]).
pub(crate) fn print_stderr(text: &str) -> std::result::Result<(), WorkflowError> {
    let done = std::io::stderr().write_all(text.as_bytes());
    done.map_err(|error| {
        STDERR_LOST.store(true, Ordering::Relaxed);
        os::oserror(&error, None, None)
    })
}

/// Whether something that this process wrote to stderr was lost.
pub(crate) fn stderr_lost() -> bool {
    STDERR_LOST.load(Ordering::Relaxed)
}

fn log(message: &str) -> Result<()> {
    Ok(print_stderr(&format!("workflow-manager: {message}\n"))?)
}

static LOGGED_ONCE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// [`log`], but an identical message prints once until [`reset_logged_once`].
pub(crate) fn log_once(message: &str) -> Result<()> {
    let mut logged = LOGGED_ONCE.lock().unwrap_or_else(|e| e.into_inner());
    match logged.insert(message.to_owned()) {
        true => log(message),
        false => Ok(()),
    }
}

/// Forgets what was logged once (each CLI invocation starts afresh).
pub fn reset_logged_once() {
    let mut logged = LOGGED_ONCE.lock().unwrap_or_else(|e| e.into_inner());
    logged.clear();
}

// ---------------------------------------------------------------------- pins

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pin {
    pub version: String,
    pub archive: String,
    pub sha256: String,
    pub manifest_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    pub repository: String,
    pub(crate) releases: Vec<Pin>,
}

fn is_hex64(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn dict<const N: usize>(fields: [(&str, &str); N]) -> Value {
    let own = |(name, text): (&str, &str)| (name.to_owned(), Value::Str(text.to_owned()));
    Value::Dict(fields.map(own).into())
}

impl Pins {
    /// `load_pins`: the text of a pin file, checked for shape. A malformed one is refused, since
    /// guessing what the trust root meant would defeat it. `path` is only for the message.
    pub fn parse(text: &str, path: &Path) -> Result<Self> {
        Self::checked(text).map_err(|error| {
            let path = os::path_text(path);
            integrity(
                format!("the pin file {path} is malformed: {}", error.message()),
                "pin-file",
            )
        })
    }

    fn checked(text: &str) -> std::result::Result<Self, WorkflowError> {
        let malformed = |message| WorkflowError::builtin("ValueError", message);
        let data = loads(text).map_err(|e| WorkflowError::from_loads_error(&e))?;
        let schema = subscript(&data, "schema_version")?;
        if *schema != Value::int(PINS_SCHEMA_VERSION) {
            return Err(malformed(format!("schema_version {}", schema.py_repr()?)));
        }
        let repository = match subscript(&data, "repository")? {
            Value::Str(name) if !name.is_empty() => name.clone(),
            _ => return Err(malformed("repository is not a name".to_owned())),
        };
        let listed = subscript(&data, "releases")?;
        let Value::Dict(listed) = listed else {
            let message = format!("'{}' object has no attribute 'items'", listed.type_name());
            return Err(WorkflowError::builtin("AttributeError", message));
        };
        let mut releases = Vec::with_capacity(listed.len());
        for (version, entry) in listed {
            let archive = subscript(entry, "archive")?;
            let sha256 = subscript(entry, "sha256")?;
            let manifest_sha256 = subscript(entry, "manifest_sha256")?;
            let expected = archive_name(version);
            if *archive != Value::Str(expected.clone()) {
                let archive = archive.py_repr()?;
                return Err(malformed(format!("{version}: archive {archive}")));
            }
            let digest = |value: &Value| match value {
                Value::Str(digest) if is_hex64(digest) => Ok(digest.clone()),
                other => Err(malformed(format!("{version}: digest {}", other.py_repr()?))),
            };
            releases.push(Pin {
                version: version.clone(),
                archive: expected,
                sha256: digest(sha256)?,
                manifest_sha256: digest(manifest_sha256)?,
            });
        }
        Ok(Pins {
            repository,
            releases,
        })
    }

    pub fn get(&self, version: &str) -> Option<&Pin> {
        self.releases.iter().find(|pin| pin.version == version)
    }

    /// Every pinned version, oldest first.
    pub fn versions(&self) -> Result<Vec<String>> {
        oldest_first(self.releases.iter().map(|pin| pin.version.clone()))
    }

    /// The installation record's `source` for bytes bound to a pin of this file.
    fn source_record(&self, pin: &Pin) -> Value {
        dict([
            ("kind", "package"),
            ("repository", &self.repository),
            ("archive", &pin.archive),
            ("sha256", &pin.sha256),
        ])
    }
}

/// `sorted(versions, key=_version_key)`
fn oldest_first(versions: impl IntoIterator<Item = String>) -> Result<Vec<String>> {
    let keyed = |version: String| Ok((version_key(&version)?, version));
    let mut versions: Vec<(Vec<VersionPart>, String)> =
        versions.into_iter().map(keyed).collect::<Result<_>>()?;
    versions.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(versions.into_iter().map(|(_, version)| version).collect())
}

// -------------------------------------------------------------------- source

/// Refuses all but `https://`, `file://`, and `http://` to a loopback host, and a host with an escaped
/// character.
pub(crate) fn check_url(url: &str) -> Result<()> {
    let parts = urlsplit(url)?;
    if parts.scheme != "file" && host_and_port(&parts.netloc).contains('%') {
        let shown = py_repr_str(url);
        let message =
            format!("refusing release source {shown}: the host holds an escaped character");
        return Err(unavailable(message, None));
    }
    match parts.scheme.as_str() {
        "https" | "file" => Ok(()),
        "http" if is_loopback(parts.hostname.as_deref()) => Ok(()),
        _ => {
            let message = format!(
                "refusing release source {}: use https://, file://, or http:// to a loopback host",
                py_repr_str(url)
            );
            Err(unavailable(message, None))
        }
    }
}

/// How bytes come from a source that is a URL.
pub trait Transport {
    /// `_http_read`: the bytes at `url`, at most `cap` of them, before `deadline`. A failure to get
    /// them is a [`ReleaseUnavailableError`], or a [`DiscoveryFailure`] once the time is up; never
    /// an `OSError`.
    fn read(
        &self,
        url: &str,
        cap: usize,
        deadline: Option<&Deadline>,
        accept: Option<&str>,
    ) -> Result<Vec<u8>>;

    /// The URL half of `ReleaseSource.fetch`: `url` copied to `dest`, at most
    /// [`MAX_ASSET_BYTES`]. An `OSError` is for [`ReleaseSource::fetch`] to name.
    fn copy(&self, url: &str, dest: &Path) -> Result<()>;
}

/// A URL template with a `{version}` field, or a local directory holding `<version>/`
/// subdirectories with the three assets.
#[derive(Clone)]
pub struct ReleaseSource<'a> {
    pub value: String,
    pub directory: Option<PathBuf>,
    transport: &'a dyn Transport,
}

impl<'a> ReleaseSource<'a> {
    pub fn new(value: &str, transport: &'a dyn Transport) -> Result<Self> {
        let is_url = value.contains("://");
        if is_url {
            if !value.contains("{version}") {
                let shown = py_repr_str(value);
                let message = format!("release source {shown} has no {{version}} field");
                return Err(unavailable(message, Some("no-version-field")));
            }
            check_url(value)?;
        }
        Ok(ReleaseSource {
            value: value.to_owned(),
            directory: (!is_url).then(|| os::py_normalize(Path::new(value))),
            transport,
        })
    }

    /// `--release-source`, else the environment, else the default.
    pub fn select(
        option: Option<&OsStr>,
        environ: Environ,
        transport: &'a dyn Transport,
    ) -> Result<Self> {
        if let Some(option) = option.filter(|option| !option.is_empty()) {
            return Self::new(utf8(Path::new(option))?, transport);
        }
        match environ(SOURCE_ENV).filter(|value| !value.is_empty()) {
            None => Self::new(DEFAULT_SOURCE, transport),
            Some(value) => Self::new(utf8(Path::new(&value))?, transport),
        }
    }

    /// Where the asset `name` of `version` is: a path or a URL.
    pub fn location(&self, version: &str, name: &str) -> Result<String> {
        if !is_strict_version(version) {
            let version = Value::Str(version.to_owned());
            return Err(not_a_version(&version, Origin::Option));
        }
        if let Some(directory) = &self.directory {
            let folder = os::py_join(directory, Path::new(version));
            return Ok(os::path_text(&os::py_join(&folder, Path::new(name))));
        }
        let base = self.value.replace("{version}", version);
        Ok(format!("{}/{}", base.trim_end_matches('/'), quote(name)))
    }

    /// Copies one asset to `dest`, at most [`MAX_ASSET_BYTES`]. Any failure to obtain it is a
    /// [`ReleaseUnavailableError`].
    pub fn fetch(&self, version: &str, name: &str, dest: &Path) -> Result<()> {
        let location = self.location(version, name)?;
        let copied = match self.directory {
            Some(_) => open_file(&location).and_then(|mut f| copy_capped(&mut f, dest, &location)),
            None => self.transport.copy(&location, dest),
        };
        copied.map_err(|error| self.cannot_fetch(version, &location, error))
    }

    /// One asset held in memory, at most `cap` bytes. Writes nothing.
    pub fn read(
        &self,
        version: &str,
        name: &str,
        cap: usize,
        deadline: Option<&Deadline>,
    ) -> Result<Vec<u8>> {
        let location = self.location(version, name)?;
        let data = match self.directory {
            Some(_) => open_file(&location)
                .and_then(|mut file| read_capped(&mut file, cap, &location, deadline)),
            None => self.transport.read(&location, cap, deadline, None),
        };
        data.map_err(|error| self.cannot_fetch(version, &location, error))
    }

    fn cannot_fetch(&self, version: &str, location: &str, error: SourceError) -> SourceError {
        if !error.is_of_a_fetch() {
            return error;
        }
        let (kind, source) = match &self.directory {
            Some(directory) => ("fetch-directory", os::path_text(directory)),
            None => ("fetch-url", self.value.clone()),
        };
        SourceError::Unavailable(ReleaseUnavailableError {
            message: format!("cannot fetch {location}: {error}"),
            kind: Some(kind),
            version: Some(version.to_owned()),
            source: Some(source),
        })
    }

    /// Which source served bytes: `github:<repository>` for the default, `dir:<path>` for a
    /// directory, `template:<url>` for another template.
    pub fn identity(&self, repository: &str) -> Result<String> {
        match &self.directory {
            Some(directory) => {
                let path = py_abspath(directory).map_err(|e| os::oserror(&e, None, None))?;
                Ok(format!("dir:{}", utf8(&path)?))
            }
            None if self.value == DEFAULT_SOURCE => Ok(format!("github:{repository}")),
            None => Ok(format!("template:{}", self.value)),
        }
    }

    /// The versions the source says exist, or `None` when it has no listing (a URL template).
    pub fn listing(&self, repository: &str, deadline: &Deadline) -> Result<Option<Listing>> {
        if let Some(directory) = &self.directory {
            return list_directory(directory).map(Some);
        }
        if self.value != DEFAULT_SOURCE {
            return Ok(None);
        }
        let url = GITHUB_LISTING_URL.replace("{repository}", &quote(repository));
        let accept = Some("application/vnd.github+json");
        let raw = self
            .transport
            .read(&url, MAX_LISTING_BYTES, Some(deadline), accept)
            .map_err(|error| match error {
                SourceError::Unavailable(error) => discovery_failure(error.message),
                other => other,
            })?;
        parse_github_listing(&raw).map(Some)
    }

    /// Reads a version's `SHA256SUMS` and manifest asset and checks them against each other; a
    /// [`Candidate`] is not yet installed or trusted.
    pub fn inspect(&self, version: &str, deadline: Option<&Deadline>) -> Result<Candidate> {
        let sums = self.read(version, SUMS_NAME, MAX_SUMS_BYTES, deadline)?;
        let pin = derive_pin(version, &String::from_utf8_lossy(&sums))?;
        let asset = manifest_asset_name(version);
        let manifest = self.read(version, &asset, MAX_MANIFEST_ASSET_BYTES, deadline)?;
        let actual = sha256(&manifest);
        if actual != pin.manifest_sha256 {
            return Err(integrity(
                format!(
                    "release {version}'s manifest asset has digest {actual}, {SUMS_NAME} lists {}",
                    pin.manifest_sha256
                ),
                "digest",
            ));
        }
        let malformed = |message: &str| {
            let message = format!("release {version}'s manifest asset is malformed: {message}");
            integrity(message, "manifest-shape")
        };
        let document = read_document(&manifest, malformed)?;
        let named = subscript(&document, "workflow_version").map_err(|e| malformed(e.message()))?;
        if *named != Value::Str(version.to_owned()) {
            let named = named.py_repr()?;
            let message = format!("release {version}'s manifest asset names release {named}");
            return Err(integrity(message, "manifest-shape"));
        }
        Ok(Candidate {
            version: version.to_owned(),
            pin,
            manifest,
        })
    }
}

/// `json.loads(data)`; `malformed` gives the failure for the text of its `ValueError`.
fn read_document(data: &[u8], malformed: impl Fn(&str) -> SourceError) -> Result<Value> {
    loads_bytes(data).map_err(|error| match error {
        // Python reads such a document.
        LoadsBytesError::Loads(e @ LoadsError::OutOfDomain(_)) => {
            WorkflowError::from_loads_error(&e).into()
        }
        LoadsBytesError::Loads(e) => malformed(e.message()),
        LoadsBytesError::Unicode(e) => malformed(&e.to_string()),
        LoadsBytesError::Codec(e) => malformed(&e.to_string()),
    })
}

/// A path that is recorded or compared as text. Python keeps a byte that is not UTF-8 as a lone
/// surrogate, which no document of the port can hold (D-006).
fn utf8(path: &Path) -> std::result::Result<&str, WorkflowError> {
    path.to_str().ok_or_else(|| {
        let message = format!("the release source {} is not UTF-8", os::path_text(path));
        WorkflowError::domain_refusal("D-006", message)
    })
}

/// One command's choosing walk shares this much time.
pub struct Deadline(Instant);

impl Default for Deadline {
    fn default() -> Self {
        Self::after(Duration::from_secs(DISCOVERY_DEADLINE_SECONDS))
    }
}

impl Deadline {
    pub fn after(time: Duration) -> Self {
        Deadline(Instant::now() + time)
    }

    pub(crate) fn end(&self) -> Instant {
        self.0
    }

    /// Zero once the time is up.
    pub fn remaining(&self) -> Duration {
        self.0.saturating_duration_since(Instant::now())
    }

    /// The next request's timeout: the smaller of the per-request bound and what remains. A
    /// [`DiscoveryFailure`] once nothing remains.
    pub fn timeout(&self) -> Result<Duration> {
        let left = self.remaining();
        if left.is_zero() {
            return Err(expired());
        }
        Ok(left.min(Duration::from_secs(DISCOVERY_TIMEOUT_SECONDS)))
    }
}

/// What a source says it publishes.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub versions: Vec<String>,
    /// False when the listing may be truncated.
    pub complete: bool,
    /// Versions that looked like a release but failed a rule, and why.
    pub rejected: Vec<(String, &'static str)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub version: String,
    pub pin: Pin,
    pub manifest: Vec<u8>,
}

/// `open(path, "rb")`
fn open_file(path: &str) -> Result<File> {
    let path = Path::new(path);
    let failed = |e: &std::io::Error| os::oserror(e, Some(path), None);
    let file = File::open(path).map_err(|e| failed(&e))?;
    if file.metadata().is_ok_and(|m| m.is_dir()) {
        return Err(failed(&os::errno_error(21)).into());
    }
    Ok(file)
}

/// `_read_capped`: one `read` at a time, so the deadline is checked as often as bytes arrive.
pub(crate) fn read_capped(
    stream: &mut dyn Read,
    cap: usize,
    location: &str,
    deadline: Option<&Deadline>,
) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    let mut chunk = vec![0; 1 << 16];
    loop {
        let count = match stream.read(&mut chunk) {
            Ok(0) => return Ok(data),
            Ok(count) => count,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(os::oserror(&e, None, None).into()),
        };
        if data.len() + count > cap {
            let message = format!("{location} is larger than {cap} bytes");
            return Err(unavailable(message, Some("source-response")));
        }
        data.extend_from_slice(&chunk[..count]);
        if let Some(deadline) = deadline {
            deadline.timeout()?;
        }
    }
}

/// `_copy_capped`
pub(crate) fn copy_capped(stream: &mut dyn Read, dest: &Path, location: &str) -> Result<()> {
    let mut out = File::create(dest).map_err(|e| os::oserror(&e, Some(dest), None))?;
    let failed = |e: std::io::Error| os::oserror(&e, None, None);
    let mut total = 0;
    loop {
        let mut chunk = Vec::new();
        let mut part = (&mut *stream).take(1 << 20);
        part.read_to_end(&mut chunk).map_err(failed)?;
        if chunk.is_empty() {
            return Ok(());
        }
        total += chunk.len();
        if total > MAX_ASSET_BYTES {
            let message = format!("{location} is larger than {MAX_ASSET_BYTES} bytes");
            return Err(unavailable(message, Some("source-response")));
        }
        out.write_all(&chunk).map_err(failed)?;
    }
}

fn list_directory(directory: &Path) -> Result<Listing> {
    let names = os::scandir_names(directory).map_err(|error| {
        let directory = os::path_text(directory);
        discovery_failure(format!("cannot read {directory}: {}", error.message()))
    })?;
    let names = names.into_iter().filter_map(|name| name.into_string().ok());
    let published = names.filter(|name| {
        let folder = os::py_join(directory, Path::new(name));
        let assets = [
            SUMS_NAME.to_owned(),
            archive_name(name),
            manifest_asset_name(name),
        ];
        is_strict_version(name)
            && assets
                .iter()
                .all(|asset| os::py_is_file(&os::py_join(&folder, Path::new(asset))))
    });
    Ok(Listing {
        versions: oldest_first(published)?,
        complete: true,
        rejected: Vec::new(),
    })
}

/// The candidates in a GitHub releases listing: not a draft or prerelease, a `vX.Y.Z` tag, the
/// three assets, and `immutable: true` (the field's absence is a failure).
pub fn parse_github_listing(raw: &[u8]) -> Result<Listing> {
    let data = read_document(raw, |error| {
        discovery_failure(format!("the releases listing is not JSON: {error}"))
    })?;
    let Value::List(items) = &data else {
        let reason = "the releases listing is not a list";
        return Err(discovery_failure(reason.to_owned()));
    };
    let mut versions = Vec::new();
    let mut rejected: Vec<(String, &'static str)> = Vec::new();
    for item in items {
        let set = |key| item.get(key).is_some_and(truthy);
        if set("draft") || set("prerelease") {
            continue;
        }
        let Some(Value::Str(tag)) = item.get("tag_name") else {
            continue;
        };
        let Some(version) = tag.strip_prefix('v').filter(|v| is_strict_version(v)) else {
            continue;
        };
        let assets = match item.get("assets") {
            Some(Value::List(assets)) => assets.as_slice(),
            _ => &[],
        };
        let mut names = Vec::new();
        for asset in assets.iter().filter(|a| matches!(a, Value::Dict(_))) {
            let name = asset.get("name").unwrap_or(&Value::None);
            if matches!(name, Value::List(_) | Value::Dict(_)) {
                let name = name.type_name();
                return Err(type_error(format!(
                    "cannot use '{name}' as a set element (unhashable type: '{name}')"
                ))
                .into());
            }
            names.push(name);
        }
        let wanted = [
            SUMS_NAME.to_owned(),
            archive_name(version),
            manifest_asset_name(version),
        ];
        let why = if !wanted.map(Value::Str).iter().all(|w| names.contains(&w)) {
            "it does not list its three assets"
        } else if !matches!(item.get("immutable"), Some(Value::Bool(true))) {
            "it is not marked immutable"
        } else {
            if !versions.iter().any(|known| known == version) {
                versions.push(version.to_owned());
            }
            continue;
        };
        match rejected.iter_mut().find(|(known, _)| known == version) {
            Some(known) => known.1 = why,
            None => rejected.push((version.to_owned(), why)),
        }
    }
    Ok(Listing {
        versions: oldest_first(versions)?,
        complete: items.len() < LISTING_PAGE_SIZE,
        rejected,
    })
}

/// The pin a release's own `SHA256SUMS` gives: it must list exactly the archive and the manifest
/// asset, each with a well-formed digest.
pub fn derive_pin(version: &str, sums_text: &str) -> Result<Pin> {
    let sums = parse_sums_text(sums_text, SUMS_NAME)?;
    let (archive, manifest) = exactly_both(version, &sums)?;
    Ok(Pin {
        version: version.to_owned(),
        archive: archive_name(version),
        sha256: archive.clone(),
        manifest_sha256: manifest.clone(),
    })
}

/// The digests of the archive and the manifest asset, when `sums` lists nothing else.
fn exactly_both<'a>(
    version: &str,
    sums: &'a BTreeMap<String, String>,
) -> Result<(&'a String, &'a String)> {
    let (archive, manifest) = (archive_name(version), manifest_asset_name(version));
    match (sums.get(&archive), sums.get(&manifest)) {
        (Some(a), Some(m)) if sums.len() == 2 => Ok((a, m)),
        _ => {
            let names: Vec<_> = sums.keys().cloned().collect();
            let message = format!(
                "release {version}'s {SUMS_NAME} lists {}, not exactly {archive} and {manifest}",
                py_repr_list(&names)
            );
            Err(integrity(message, "digest"))
        }
    }
}

/// `_parse_sums_text`: the digest of each file name.
pub(crate) fn parse_sums_text(text: &str, name: &str) -> Result<BTreeMap<String, String>> {
    let mut sums = BTreeMap::new();
    for line in splitlines(text, false) {
        let entry = line
            .split_once("  ")
            .filter(|(digest, file)| is_hex64(digest) && !file.is_empty())
            .filter(|(_, file)| !file.contains(is_space));
        let Some((digest, file)) = entry else {
            let message = format!("{name} has a malformed line {}", py_repr_str(line));
            return Err(integrity(message, "digest"));
        };
        if sums.insert(file.to_owned(), digest.to_owned()).is_some() {
            return Err(integrity(format!("{name} lists {file} twice"), "digest"));
        }
    }
    Ok(sums)
}

/// `path.read_text("utf-8", "replace")`
fn read_text_replace(path: &Path) -> Result<String> {
    Ok(os::read_text_replace(path).map_err(|e| e.exception(path))?)
}

// ----------------------------------------------------------------- snapshots

/// A temporary directory of this process, removed when dropped.
pub(crate) struct TempTree(pub(crate) PathBuf);

impl Drop for TempTree {
    fn drop(&mut self) {
        os::rmtree_ignore_errors(&self.0);
    }
}

/// A [`Release`] read from a private copy that this process owns and removes when dropped, so a
/// caller must not end the process (`std::process::exit`) while it holds one.
pub struct SnapshotRelease {
    release: Release,
    /// The installation record's `source` for these bytes.
    pub source: Value,
    _copy: TempTree,
}

impl SnapshotRelease {
    fn new(copy: TempTree, source: Value) -> Result<Self> {
        Ok(SnapshotRelease {
            release: Release::new(&copy.0)?,
            source,
            _copy: copy,
        })
    }
}

impl Deref for SnapshotRelease {
    type Target = Release;

    fn deref(&self) -> &Release {
        &self.release
    }
}

const EISDIR: i32 = 21;
const ENOSPC: i32 = 28;

/// `shutil.copyfile(source, dest)` into a new private directory.
///
/// CPython copies with `copy_file_range`, then with `sendfile`, and where the kernel can do neither
/// with `read` and `write`. Only the first two put the names on their error, and they leave one
/// that comes before the first byte to the next, unless the disk is full. So for regular files an
/// error has both names when something was copied or the error is `ENOSPC`, and none otherwise.
fn copyfile(source: &Path, dest: &Path) -> std::result::Result<(), WorkflowError> {
    refuse_nul_path(source, Some("stat"))?;
    if fs::metadata(source).is_ok_and(|m| m.file_type().is_fifo()) {
        let message = format!("`{}` is a named pipe", os::path_text(source));
        return Err(WorkflowError::stdlib("SpecialFileError", message));
    }
    let mut input = File::open(source).map_err(|e| os::oserror(&e, Some(source), None))?;
    if input.metadata().is_ok_and(|m| m.is_dir()) {
        return Err(os::oserror(&os::errno_error(EISDIR), Some(source), None));
    }
    let mut output = File::create(dest).map_err(|e| os::oserror(&e, Some(dest), None))?;
    let copied = std::io::copy(&mut input, &mut output);
    copied.map(drop).map_err(|error| {
        let begun = output.stream_position().is_ok_and(|position| position > 0);
        let named = begun || error.raw_os_error() == Some(ENOSPC);
        os::oserror(&error, named.then_some(source), named.then_some(dest))
    })
}

fn set_mode(path: &Path, mode: u32) -> std::result::Result<(), WorkflowError> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|e| os::oserror(&e, Some(path), None))
}

/// `_copy_snapshot`: the files that the manifest of `tree` lists, copied into a fresh private
/// directory with the modes it records. The manifest is read from the copy, so the files copied
/// are the ones the copied manifest names.
///
/// `parent` is the parent of the fresh directory. The read-only commands pass one they validated,
/// so no probe file is written where `gettempdir` would have looked.
fn copy_snapshot(tree: &Path, parent: Option<&Path>) -> Result<TempTree> {
    let parent = match parent {
        Some(parent) => parent.to_owned(),
        None => gettempdir()?,
    };
    let snapshot = TempTree(mkdtemp(b"workflow-release-", &parent)?);
    match fill_snapshot(tree, &snapshot.0) {
        Err(error @ SourceError::Release(ReleaseError::Python(_))) => {
            let tree = os::path_text(tree);
            let message = format!("cannot snapshot the release at {tree}: {error}");
            Err(integrity(message, "local-release"))
        }
        filled => filled.map(|()| snapshot),
    }
}

fn fill_snapshot(tree: &Path, snapshot: &Path) -> Result<()> {
    set_mode(snapshot, 0o700)?;
    let copied_manifest = os::py_join(snapshot, Path::new(MANIFEST_NAME));
    copyfile(
        &os::py_join(tree, Path::new(MANIFEST_NAME)),
        &copied_manifest,
    )?;
    let manifest = read_json(&copied_manifest)?;
    let artifacts = subscript(&manifest, "artifacts")?;
    for record in concatenated(artifacts, subscript(&manifest, "templates")?)? {
        let location = subscript(&record, "location")?;
        let shown = location.py_repr()?;
        let Value::Str(location) = location else {
            let tree = os::path_text(tree);
            let message = format!(
                "manifest.json at {tree} is malformed: a location that is not text ({shown})"
            );
            return Err(integrity(message, "manifest-shape"));
        };
        // An absolute location starts with an empty part.
        if location.split('/').any(|p| matches!(p, "" | "." | "..")) {
            let message = format!("unsafe manifest location {shown}");
            return Err(integrity(message, "local-release"));
        }
        let source = os::py_join(tree, Path::new(location));
        if os::py_is_symlink(&source) {
            return Err(integrity(format!("{location} is a link"), "local-release"));
        }
        let dest = os::py_join(snapshot, Path::new(location));
        os::mkdir_parents_exist_ok(&os::py_parent(&dest))?;
        copyfile(&source, &dest)?;
        let executable = record.get("executable").is_some_and(truthy);
        set_mode(&dest, if executable { 0o755 } else { 0o644 })?;
    }
    Ok(())
}

/// Why `snapshot` is not release `version` bound to `manifest_sha256` (`None`: bound to its own
/// manifest only). Empty means it is.
fn snapshot_problems(
    snapshot: &Path,
    version: &Value,
    manifest_sha256: Option<&str>,
) -> Result<Vec<String>> {
    let actual = file_sha256(&os::py_join(snapshot, Path::new(MANIFEST_NAME)))?;
    if let Some(pinned) = manifest_sha256.filter(|pinned| *pinned != actual) {
        return Ok(vec![format!(
            "manifest.json has digest {actual}, the pin records {pinned}"
        )]);
    }
    let release = match Release::new(snapshot) {
        Ok(release) => release,
        Err(error) => {
            let error = SourceError::from(error);
            return Ok(vec![format!("unreadable manifest: {error}")]);
        }
    };
    if release.version != *version {
        return Ok(vec![format!(
            "manifest names release {}, not {}",
            release.version.py_repr()?,
            version.py_repr()?
        )]);
    }
    Ok(release.verify()?)
}

// --------------------------------------------------------------------- cache

/// `--release-cache`, else the environment, else the XDG cache directory.
pub fn cache_root(
    option: Option<&Path>,
    environ: Environ,
) -> std::result::Result<PathBuf, WorkflowError> {
    let set = |name| environ(name).filter(|value| !value.is_empty());
    let named = option.filter(|option| !option.as_os_str().is_empty());
    if let Some(root) = named.map(Path::to_owned).or(set(CACHE_ENV).map(Into::into)) {
        return Ok(os::py_normalize(&root));
    }
    let base = match set("XDG_CACHE_HOME") {
        Some(base) => PathBuf::from(base),
        None => os::py_join(&home(std::env::var_os("HOME"))?, Path::new(".cache")),
    };
    Ok(os::py_join(&base, Path::new("workflow-manager/releases")))
}

/// `Path.home()`. An empty `variable` is the root directory; `home_dir` would ignore it.
pub(crate) fn home(variable: Option<OsString>) -> std::result::Result<PathBuf, WorkflowError> {
    let found = variable.or_else(|| std::env::home_dir().map(PathBuf::into_os_string));
    let mut home = found.unwrap_or_else(|| "~".into()).into_encoded_bytes();
    while home.last() == Some(&b'/') {
        home.pop();
    }
    match home.as_slice() {
        b"" => Ok("/".into()),
        b"~" => {
            let message = "Could not determine home directory.";
            Err(WorkflowError::builtin("RuntimeError", message))
        }
        home => Ok(OsStr::from_bytes(home).into()),
    }
}

/// Why a polled lock was not taken.
enum LockFailure {
    Interrupted,
    Os(std::io::Error),
}

impl From<Interrupted> for LockFailure {
    fn from(_: Interrupted) -> Self {
        LockFailure::Interrupted
    }
}

/// Why a pin binds a release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Trust {
    /// It is one of the pins this Manager was built with.
    Pinned,
    /// It was derived from the source's `SHA256SUMS`.
    Discovered,
}

/// What a command checks of a fetched release before it is stored.
pub type Admit<'a> = &'a dyn Fn(&Release) -> Result<()>;

type Written<'a> = &'a dyn Fn(&Path, &Path);

/// Verified, extracted packages under `<root>/<version>/`: the three assets, `tree/` and `complete`
/// (the archive digest, written last).
///
/// The cache is not trusted: every hit is checked against its pin again, and every use goes through
/// a private snapshot taken and checked under the entry's lock.
pub struct ReleaseCache<'a> {
    pub root: PathBuf,
    pub source: Option<ReleaseSource<'a>>,
    pub pins: &'a Pins,
    /// Whether a version with no pin may be installed; `--pinned-only` is false.
    pub discover: bool,
    /// Called with the fetched release, still in private staging: an error leaves the cache as it
    /// was.
    pub admit: Option<Admit<'a>>,
    /// Where a Ctrl-C is seen: before each external step and while waiting for a lock. It
    /// then fails as Python's `KeyboardInterrupt`.
    pub interrupts: Option<&'a Interrupts>,
    /// Test seam: called with the snapshot and the entry between the copy and its check, to stand
    /// in for a writer that ignores the lock.
    pub(crate) after_snapshot_copy: Option<Written<'a>>,
}

impl<'a> ReleaseCache<'a> {
    /// A cache that accepts only what `pins` names, until `discover` is set.
    pub fn new(root: &Path, source: Option<ReleaseSource<'a>>, pins: &'a Pins) -> Self {
        ReleaseCache {
            root: os::py_normalize(root),
            source,
            pins,
            discover: false,
            admit: None,
            interrupts: None,
            after_snapshot_copy: None,
        }
    }

    fn check_interrupt(&self) -> Result<()> {
        let checked = self.interrupts.map_or(Ok(()), Interrupts::check);
        Ok(checked.map_err(keyboard_interrupt)?)
    }

    pub fn entry(&self, version: &str) -> PathBuf {
        os::py_join(&self.root, Path::new(version))
    }

    /// Which source this run names.
    pub fn identity(&self) -> Result<Option<String>> {
        let identity = |source: &ReleaseSource| source.identity(&self.pins.repository);
        self.source.as_ref().map(identity).transpose()
    }

    /// Whether the entry holds the package (no network, no lock).
    pub fn cached(&self, version: &Value) -> Result<bool> {
        let (version, pin) = self.pinned_or_discoverable(version)?;
        Ok(match pin {
            Some(pin) => self.is_hit(&self.entry(version), pin, Trust::Pinned, false),
            None => self.local_pin(version).is_some_and(|pin| {
                self.is_hit(&self.entry(version), &pin, Trust::Discovered, false)
            }),
        })
    }

    /// The manifest of a cache entry this run trusts (a hit for its pin or for this source), or
    /// `None`. No network, no lock.
    pub fn cached_manifest(&self, version: &Value) -> Result<Option<Vec<u8>>> {
        require_hashable(version)?;
        let Ok((version, pin)) = self.pinned_or_discoverable(version) else {
            return Ok(None);
        };
        let entry = self.entry(version);
        let (pin, trust) = match pin {
            Some(pin) => (Some(pin.clone()), Trust::Pinned),
            None => (self.local_pin(version), Trust::Discovered),
        };
        let hit = pin.filter(|pin| self.is_hit(&entry, pin, trust, false));
        Ok(hit.and_then(|pin| pinned_manifest(&entry, &pin)))
    }

    /// The pin of `version`, or `None` when it has none but may be discovered.
    fn pinned_or_discoverable<'v>(&self, version: &'v Value) -> Result<(&'v str, Option<&'a Pin>)> {
        require_hashable(version)?;
        let Value::Str(name) = version else {
            return Err(not_a_version(version, Origin::Option));
        };
        let pin = self.pins.get(name);
        if pin.is_none() {
            if !is_strict_version(name) {
                return Err(not_a_version(version, Origin::Option));
            }
            if !self.discover {
                return Err(self.unpinned(name));
            }
        }
        Ok((name, pin))
    }

    fn unpinned(&self, version: &str) -> SourceError {
        let pinned = match self.pins.versions() {
            Ok(versions) if versions.is_empty() => "none".to_owned(),
            Ok(versions) => versions.join(", "),
            Err(error) => return error,
        };
        SourceError::NotPublished(ReleaseNotPublishedError {
            message: format!(
                "release {version} is not published: this Manager has no pin for it \
                 (pinned: {pinned})"
            ),
            kind: "unpinned",
            origin: Origin::Option,
        })
    }

    /// Whether the entry's `SOURCE` record names a discovered release, and its source.
    fn discovered_from(&self, entry: &Path) -> Option<Value> {
        let stored = read_json(&os::py_join(entry, Path::new(SOURCE_NAME))).ok()?;
        let discovered = Value::Str(TRUST_DISCOVERED.to_owned());
        let from = stored.get("from").cloned().unwrap_or(Value::None);
        (stored.get("trust") == Some(&discovered)).then_some(from)
    }

    fn source_matches(&self, entry: &Path) -> Result<bool> {
        let Some(from) = self.discovered_from(entry) else {
            return Ok(false);
        };
        let identity = self.identity()?;
        Ok(identity.is_some_and(|identity| from == Value::Str(identity)))
    }

    /// The pin that the entry's own `SHA256SUMS` gives.
    fn stored_pin(&self, entry: &Path, version: &str) -> Result<Pin> {
        let sums = read_text_replace(&os::py_join(entry, Path::new(SUMS_NAME)))?;
        derive_pin(version, &sums)
    }

    /// The derived pin of a discovered entry that this run's source wrote (a hit is still checked
    /// against it by `is_hit`).
    pub(crate) fn local_pin(&self, version: &str) -> Option<Pin> {
        let entry = self.entry(version);
        if os::py_is_symlink(&entry)
            || !os::py_is_file(&os::py_join(&entry, Path::new(COMPLETE_NAME)))
            || !self.source_matches(&entry).ok()?
        {
            return None;
        }
        self.stored_pin(&entry, version).ok()
    }

    /// The derived pin from the source's own `SHA256SUMS`.
    fn derive(&self, version: &str) -> Result<Pin> {
        let source = self.source.as_ref();
        let source = source.ok_or_else(|| self.unpinned(version))?;
        let sums = source.read(version, SUMS_NAME, MAX_SUMS_BYTES, None)?;
        derive_pin(version, &String::from_utf8_lossy(&sums))
    }

    /// Versions usable with no network, oldest first: the pins, and the discovered entries that
    /// this run's source wrote.
    pub fn known_local(&self) -> Result<Vec<String>> {
        let mut versions: BTreeSet<_> = self.pins.versions()?.into_iter().collect();
        if self.discover && os::py_is_dir(&self.root) {
            for name in os::scandir_names(&self.root).unwrap_or_default() {
                let Ok(name) = name.into_string() else {
                    continue;
                };
                if is_strict_version(&name)
                    && !versions.contains(&name)
                    && self.local_pin(&name).is_some()
                {
                    versions.insert(name);
                }
            }
        }
        oldest_first(versions)
    }

    /// The pin that binds `version`, and why it is trusted.
    fn trust(&self, version: &Value) -> Result<(Pin, Trust)> {
        let (name, pin) = self.pinned_or_discoverable(version)?;
        if let Some(pin) = pin {
            return Ok((pin.clone(), Trust::Pinned));
        }
        let pin = self.local_pin(name).map_or_else(|| self.derive(name), Ok)?;
        Ok((pin, Trust::Discovered))
    }

    /// The installation record's `source` for bytes bound this way.
    fn record(&self, pin: &Pin, trust: Trust) -> Result<Value> {
        let mut record = self.pins.source_record(pin);
        if let (Trust::Discovered, Value::Dict(fields)) = (trust, &mut record) {
            let from = self.identity()?.map_or(Value::None, Value::Str);
            let trust = Value::Str(TRUST_DISCOVERED.to_owned());
            fields.extend([("trust".to_owned(), trust), ("from".to_owned(), from)]);
        }
        Ok(record)
    }

    /// Takes the exclusive `flock` of an entry, waiting for it. Closing the file releases it.
    fn lock(&self, version: &str, read_only: bool) -> Result<File> {
        let path = os::py_join(&self.root, Path::new(&format!("{version}.lock")));
        let mut options = OpenOptions::new();
        options.append(true).create(true).mode(0o666);
        if read_only {
            // A lock leaf that is, or becomes, a link fails instead of redirecting the write.
            options.read(true).custom_flags(os::O_NOFOLLOW);
        }
        let open = |()| {
            let opened = options.open(&path);
            opened.map_err(|e| os::oserror(&e, Some(&path), None))
        };
        let opened = os::mkdir_parents_exist_ok(&self.root).and_then(open);
        let file = opened.map_err(|error| {
            SourceError::from(error).os_error_as("cache-unusable", |error| {
                format!(
                    "cannot use the release cache {}: {error} \
                     (choose another with --release-cache or ${CACHE_ENV})",
                    os::path_text(&self.root)
                )
            })
        })?;
        let Some(interrupts) = self.interrupts else {
            loop {
                match file.lock() {
                    Ok(()) => return Ok(file),
                    Err(e) if e.kind() == ErrorKind::Interrupted => {}
                    Err(e) => return Err(os::oserror(&e, None, None).into()),
                }
            }
        };
        // A blocking `flock` restarts after the signal, so it is polled.
        let attempt = || match file.try_lock() {
            Ok(()) => Ok(Some(())),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Interrupted => Ok(None),
            Err(TryLockError::Error(e)) => Err(LockFailure::Os(e)),
        };
        interrupts.lock(attempt).map_err(|failure| match failure {
            LockFailure::Interrupted => keyboard_interrupt(Interrupted).into(),
            LockFailure::Os(e) => SourceError::from(os::oserror(&e, None, None)),
        })?;
        Ok(file)
    }

    /// Whether the entry is intact and is what `pin` names. `any_source` also accepts a discovered
    /// entry that another source wrote.
    fn is_hit(&self, entry: &Path, pin: &Pin, trust: Trust, any_source: bool) -> bool {
        let checked = || -> Result<bool> {
            if trust == Trust::Discovered
                && (!(any_source || self.source_matches(entry)?)
                    || self.stored_pin(entry, &pin.version)? != *pin)
            {
                return Ok(false);
            }
            let complete = os::py_join(entry, Path::new(COMPLETE_NAME));
            let Ok(complete) = os::read_text(&complete) else {
                return Ok(false);
            };
            if py_strip(&complete) != pin.sha256
                || file_sha256(&os::py_join(entry, Path::new(&pin.archive)))? != pin.sha256
            {
                return Ok(false);
            }
            let tree = os::py_join(entry, Path::new(TREE_NAME));
            if file_sha256(&os::py_join(&tree, Path::new(MANIFEST_NAME)))? != pin.manifest_sha256 {
                return Ok(false);
            }
            let release = Release::new(&tree)?;
            Ok(release.version == Value::Str(pin.version.clone()) && release.verify()?.is_empty())
        };
        checked().unwrap_or(false)
    }

    /// Whether `entry` is an intact discovered entry another source wrote: trusted for that source,
    /// so it is replaced only once its successor is admitted, never discarded ahead of a refusal.
    fn trusted_elsewhere(&self, entry: &Path, version: &str) -> bool {
        !os::py_is_symlink(entry)
            && self.discovered_from(entry).is_some()
            && self
                .stored_pin(entry, version)
                .is_ok_and(|own| self.is_hit(entry, &own, Trust::Discovered, true))
    }

    fn discard(&self, entry: &Path, why: &str) -> Result<()> {
        let is_link = os::py_is_symlink(entry);
        if !os::py_exists(entry) && !is_link {
            return Ok(());
        }
        let shown = os::path_text(entry);
        log(&format!("discarding cache entry {shown}: {why}"))?;
        let removed = if os::py_is_dir(entry) && !is_link {
            shutil::rmtree(entry)
        } else {
            fs::remove_file(entry).map_err(|e| os::oserror(&e, Some(entry), None))
        };
        removed.map_err(|error| {
            SourceError::from(error).os_error_as("cache-unusable", |error| {
                format!(
                    "cannot discard the cache entry {shown} ({why}): {error}. Remove it by hand, \
                     or choose another cache with --release-cache or ${CACHE_ENV}"
                )
            })
        })
    }

    /// Fetches, checks and extracts the package into a temporary sibling of the entry, admits it,
    /// and only then discards the entry still there (for `why`) and renames the sibling into place.
    /// A refusal at any step leaves that entry as it was.
    fn fetch(&self, pin: &Pin, trust: Trust, why: Option<&str>) -> Result<()> {
        let prefix = format!(".{}.", pin.version);
        let staging = TempTree(mkdtemp(prefix.as_bytes(), &self.root)?);
        self.fetch_into(&staging.0, pin, trust, why)
            .map_err(|error| {
                error.os_error_as("cache-store", |error| {
                    let (version, root) = (&pin.version, os::path_text(&self.root));
                    format!("cannot store release {version} in the cache {root}: {error}")
                })
            })
    }

    fn fetch_into(&self, staging: &Path, pin: &Pin, trust: Trust, why: Option<&str>) -> Result<()> {
        let version = &pin.version;
        let source = self.source.as_ref().ok_or_else(|| {
            let message = "'NoneType' object has no attribute 'fetch'";
            WorkflowError::builtin("AttributeError", message)
        })?;
        let sums_path = staging.join(SUMS_NAME);
        self.check_interrupt()?;
        source.fetch(version, SUMS_NAME, &sums_path)?;
        let archive = staging.join(&pin.archive);
        self.check_interrupt()?;
        source.fetch(version, &pin.archive, &archive)?;
        let manifest_name = manifest_asset_name(version);
        let manifest = staging.join(&manifest_name);
        self.check_interrupt()?;
        source.fetch(version, &manifest_name, &manifest)?;
        self.check_interrupt()?;

        let sums = parse_sums_text(&read_text_replace(&sums_path)?, SUMS_NAME)?;
        if trust == Trust::Discovered {
            exactly_both(version, &sums)?;
        }
        let bound = |what: &str, path: &Path, name: &str, pinned: &str| {
            let actual = file_sha256(path)?;
            let listed = sums.get(name).map_or("None", String::as_str);
            if actual == pinned && listed == pinned {
                return Ok(());
            }
            let message = format!(
                "release {version}'s {what} does not match its pin: downloaded {actual}, \
                 {SUMS_NAME} lists {listed}, the pin records {pinned}"
            );
            Err(integrity(message, "digest"))
        };
        bound("archive", &archive, &pin.archive, &pin.sha256)?;
        let pinned = &pin.manifest_sha256;
        bound("manifest asset", &manifest, &manifest_name, pinned)?;

        let tree = staging.join(TREE_NAME);
        extract_package(&archive, &tree, Some(version))?;
        if file_sha256(&tree.join(MANIFEST_NAME))? != *pinned {
            let message =
                format!("release {version}'s archive carries a manifest other than the pinned one");
            return Err(integrity(message, "digest"));
        }
        if trust == Trust::Discovered {
            let from = self.identity()?.unwrap_or_default();
            let record = dumps(&dict([("trust", TRUST_DISCOVERED), ("from", &from)]))?;
            os::write_text(&staging.join(SOURCE_NAME), &format!("{record}\n"))?;
        }
        let complete = format!("{}\n", pin.sha256);
        os::write_text(&staging.join(COMPLETE_NAME), &complete)?;
        if let Some(admit) = self.admit {
            admit(&Release::new(&tree)?)?;
        }
        let entry = self.entry(version);
        if let Some(why) = why {
            self.discard(&entry, why)?;
        }
        fs::rename(staging, &entry).map_err(|e| os::oserror(&e, Some(staging), Some(&entry)))?;
        Ok(())
    }

    /// Makes the entry hold the package; returns the pin that bound it (a discovered release is
    /// derived again from the source on a refetch).
    fn ensure_locked(&self, pin: Pin, trust: Trust) -> Result<Pin> {
        let entry = self.entry(&pin.version);
        if self.is_hit(&entry, &pin, trust, false) {
            return Ok(pin);
        }
        let why = match trust {
            Trust::Pinned => "it does not match the pin",
            Trust::Discovered => "it does not match its recorded checksums or source",
        };
        if self.trusted_elsewhere(&entry, &pin.version) {
            return self.refetch(pin, trust, Some(why));
        }
        // A broken entry goes now, whatever follows.
        self.discard(&entry, why)?;
        self.refetch(pin, trust, None)
    }

    fn refetch(&self, pin: Pin, trust: Trust, why: Option<&str>) -> Result<Pin> {
        let pin = match trust {
            Trust::Pinned => pin,
            Trust::Discovered => self.derive(&pin.version)?,
        };
        self.fetch(&pin, trust, why)?;
        Ok(pin)
    }

    /// Makes the entry hold the package, fetching only on a miss, and returns the entry. Installs
    /// nothing, so it takes no snapshot.
    pub fn ensure(&self, version: &Value) -> Result<PathBuf> {
        let (pin, trust) = self.trust(version)?;
        let _lock = self.lock(&pin.version, false)?;
        let pin = self.ensure_locked(pin, trust)?;
        Ok(self.entry(&pin.version))
    }

    /// The release, from a private snapshot verified under the lock.
    ///
    /// `snapshot_parent` and `read_only` are the read-only commands': the validated parent of the
    /// snapshot, and the lock file that is never followed through a link.
    ///
    /// A snapshot that fails its check discards the entry and refetches once.
    pub fn resolve(
        &self,
        version: &Value,
        snapshot_parent: Option<&Path>,
        read_only: bool,
    ) -> Result<SnapshotRelease> {
        self.check_interrupt()?;
        let (pin, trust) = self.trust(version)?;
        let _lock = self.lock(&pin.version, read_only)?;
        let mut pin = self.ensure_locked(pin, trust)?;
        let entry = self.entry(&pin.version);
        let mut again = false;
        loop {
            let problems = match self.checked_snapshot(&entry, &pin, snapshot_parent)? {
                Ok(snapshot) => {
                    let record = self.record(&pin, trust)?;
                    if trust == Trust::Discovered {
                        log_once(&format!(
                            "using release {}, discovered from {}: this Manager has no pin for it",
                            pin.version,
                            self.identity()?.unwrap_or_default()
                        ))?;
                    }
                    return SnapshotRelease::new(snapshot, record);
                }
                Err(problems) => problems.join("; "),
            };
            if again {
                let message = format!(
                    "release {}'s cache entry changed while it was being copied, twice: {problems}",
                    pin.version
                );
                return Err(integrity(message, "cache-changed"));
            }
            again = true;
            let why = format!("it changed while it was being copied: {problems}");
            self.discard(&entry, &why)?;
            pin = self.refetch(pin, trust, None)?;
        }
    }

    /// A snapshot of the entry's tree that is what `pin` names, or the problems with it.
    fn checked_snapshot(
        &self,
        entry: &Path,
        pin: &Pin,
        parent: Option<&Path>,
    ) -> Result<std::result::Result<TempTree, Vec<String>>> {
        let tree = os::py_join(entry, Path::new(TREE_NAME));
        let snapshot = match copy_snapshot(&tree, parent) {
            Err(SourceError::Release(ReleaseError::Integrity(e))) => {
                return Ok(Err(vec![e.message]))
            }
            copied => copied?,
        };
        if let Some(written) = self.after_snapshot_copy {
            written(&snapshot.0, entry);
        }
        let version = Value::Str(pin.version.clone());
        let problems = snapshot_problems(&snapshot.0, &version, Some(&pin.manifest_sha256))?;
        Ok(match problems.is_empty() {
            true => Ok(snapshot),
            false => Err(problems),
        })
    }
}

/// The entry's manifest, only when it is the one `pin` names: a replacement of the entry after its
/// check is not served.
fn pinned_manifest(entry: &Path, pin: &Pin) -> Option<Vec<u8>> {
    let tree = os::py_join(entry, Path::new(TREE_NAME));
    let data = os::read_bytes(&os::py_join(&tree, Path::new(MANIFEST_NAME))).ok()?;
    (sha256(&data) == pin.manifest_sha256).then_some(data)
}

// ------------------------------------------------------------------ choosing

/// The releases a command with no version given may mean, newest first.
///
/// Candidates come from the pins, the cache entries this run's source wrote, `local` and, unless
/// `--pinned-only`, the source's own listing. A listed release with no pin is inspected before it
/// is offered. A failed listing or candidate is one line on standard error and the walk goes on.
/// Nothing older than the installed release, the `floor`, is offered.
///
/// It is lazy: a caller that takes the first usable candidate reads only that one's metadata.
pub struct Chooser<'c, 'a> {
    pub cache: &'c ReleaseCache<'a>,
    local: BTreeSet<String>,
    floor: Option<String>,
    /// The walk stopped for the floor.
    pub cut_by_floor: bool,
    /// Why discovery found nothing (offline, deadline), or `None`.
    pub offline: Option<String>,
    /// Versions whose metadata could be read but which were skipped, with why.
    pub skipped: Vec<(String, String)>,
    deadline: Deadline,
    walk: Option<Walk>,
}

/// What is left of a walk.
struct Walk {
    /// Usable without the source, oldest first.
    known: Vec<String>,
    /// Oldest first.
    left: Vec<String>,
}

impl<'c, 'a> Chooser<'c, 'a> {
    pub fn new(
        cache: &'c ReleaseCache<'a>,
        local: impl IntoIterator<Item = String>,
        floor: Option<&str>,
    ) -> Self {
        Chooser {
            cache,
            local: local.into_iter().collect(),
            floor: floor.map(str::to_owned),
            cut_by_floor: false,
            offline: None,
            skipped: Vec::new(),
            deadline: Deadline::default(),
            walk: None,
        }
    }

    fn below_floor(&self, version: &str) -> Result<bool> {
        match &self.floor {
            None => Ok(false),
            Some(floor) => Ok(version_key(version)? < version_key(floor)?),
        }
    }

    fn go_offline(&mut self, reason: String, known: &[String]) -> Result<()> {
        let mut newest = "no release known locally";
        for version in known {
            if !self.below_floor(version)? {
                newest = version;
            }
        }
        log(&format!(
            "could not look for newer releases: {reason}; using {newest}"
        ))?;
        self.offline = Some(reason);
        Ok(())
    }

    fn note_skipped(&mut self, version: &str, reason: &str) {
        match self.skipped.iter_mut().find(|(known, _)| known == version) {
            Some(known) => known.1 = reason.to_owned(),
            None => self.skipped.push((version.to_owned(), reason.to_owned())),
        }
    }

    fn begin(&mut self) -> Result<Walk> {
        let mut known: BTreeSet<_> = self.cache.known_local()?.into_iter().collect();
        known.extend(self.local.iter().cloned());
        let known = oldest_first(known)?;
        let mut all: BTreeSet<_> = known.iter().cloned().collect();
        if let Some(source) = self.cache.source.as_ref().filter(|_| self.cache.discover) {
            self.cache.check_interrupt()?;
            match source.listing(&self.cache.pins.repository, &self.deadline) {
                Ok(None) => {}
                Ok(Some(listing)) => {
                    all.extend(listing.versions);
                    for (version, why) in listing.rejected {
                        self.note_skipped(&version, why);
                        log(&format!("skipping release {version}: {why}"))?;
                    }
                }
                Err(error @ (SourceError::Discovery(_) | SourceError::Unavailable(_))) => {
                    self.go_offline(error.to_string(), &known)?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(Walk {
            known,
            left: oldest_first(all)?,
        })
    }

    fn advance(&mut self, walk: &mut Walk) -> Result<Option<String>> {
        while let Some(version) = walk.left.pop() {
            if self.below_floor(&version)? {
                self.cut_by_floor = true;
                walk.left.clear();
                return Ok(None);
            }
            if walk.known.contains(&version) {
                return Ok(Some(version));
            }
            let Some(source) = self
                .cache
                .source
                .as_ref()
                .filter(|_| self.offline.is_none())
            else {
                continue;
            };
            self.cache.check_interrupt()?;
            match source.inspect(&version, Some(&self.deadline)) {
                Ok(_) => return Ok(Some(version)),
                Err(SourceError::Discovery(failure)) if failure.expired => {
                    self.go_offline(failure.reason, &walk.known)?;
                }
                Err(error)
                    if matches!(
                        error,
                        SourceError::Discovery(_)
                            | SourceError::Unavailable(_)
                            | SourceError::Release(ReleaseError::Integrity(_))
                    ) || error.is_a("OSError")
                        || error.is_a("ValueError") =>
                {
                    let reason = error.to_string();
                    self.note_skipped(&version, &reason);
                    log(&format!(
                        "could not use release {version}: {reason}; skipping it"
                    ))?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(None)
    }
}

impl Iterator for Chooser<'_, '_> {
    type Item = Result<String>;

    /// The walk ends after an error.
    fn next(&mut self) -> Option<Self::Item> {
        let mut walk = match self.walk.take() {
            Some(walk) => walk,
            None => match self.begin() {
                Ok(walk) => walk,
                Err(error) => {
                    self.walk = Some(Walk {
                        known: Vec::new(),
                        left: Vec::new(),
                    });
                    return Some(Err(error));
                }
            },
        };
        let found = self.advance(&mut walk);
        if found.is_err() {
            walk.left.clear();
        }
        self.walk = Some(walk);
        found.transpose()
    }
}

// --------------------------------------------------------- local directories

/// An unpackaged release directory, under the pin rule.
///
/// Its own manifest's version must equal `requested_version` when one is given. A pinned version
/// must match its pin's `manifest_sha256`, and is then recorded as the package it is a copy of; an
/// unpinned one is an unpublished release, checked against its own manifest and recorded as local.
/// Either way it is used through a verified private snapshot.
pub fn local_release(
    directory: &Path,
    requested_version: Option<&Value>,
    pins: &Pins,
    snapshot_parent: Option<&Path>,
) -> Result<SnapshotRelease> {
    let directory = os::py_normalize(directory);
    let shown = os::path_text(&directory);
    let version = match Release::new(&directory) {
        Ok(release) => release.version,
        Err(error) => {
            let error = SourceError::from(error);
            let message = format!("{shown} is not a release: {error}");
            return Err(integrity(message, "local-release"));
        }
    };
    if version == Value::None {
        let message =
            format!("manifest.json at {shown} is malformed: workflow_version is null, not text");
        return Err(integrity(message, "manifest-shape"));
    }
    let name = text(&version)?;
    if let Some(requested) = requested_version.filter(|requested| **requested != version) {
        let requested = text(requested)?;
        let message = format!("{shown} holds release {name}, not the requested {requested}");
        return Err(integrity(message, "local-release"));
    }
    if require_hashable(&version).is_err() {
        let message = format!(
            "manifest.json at {shown} is malformed: workflow_version is a {}, not text",
            version.type_name()
        );
        return Err(integrity(message, "manifest-shape"));
    }
    let pin = match &version {
        Value::Str(name) => pins.get(name),
        _ => None,
    };
    let source = match pin {
        Some(pin) => {
            let actual = file_sha256(&os::py_join(&directory, Path::new(MANIFEST_NAME)))?;
            if actual != pin.manifest_sha256 {
                let message = format!(
                    "{shown} claims published release {name}, but its manifest.json has digest \
                     {actual} and the pin records {}",
                    pin.manifest_sha256
                );
                return Err(integrity(message, "local-release"));
            }
            pins.source_record(pin)
        }
        None => dict([("kind", "local")]),
    };
    let snapshot = copy_snapshot(&directory, snapshot_parent)?;
    let pinned = pin.map(|pin| pin.manifest_sha256.as_str());
    let problems = snapshot_problems(&snapshot.0, &version, pinned)?;
    if !problems.is_empty() {
        let problems = problems.join("; ");
        let message = format!("release {name} at {shown} fails verification: {problems}");
        return Err(integrity(message, "local-release"));
    }
    if pin.is_some() {
        log(&format!(
            "using a local copy of published release {name} from {shown}"
        ))?;
    }
    SnapshotRelease::new(snapshot, source)
}

#[cfg(test)]
#[path = "source_tests.rs"]
mod tests;
