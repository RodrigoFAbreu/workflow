//! Port of `workflow_manager/release.py`: reading one release directory.
//!
//! The manifest's records are not checked when it is read, so a record's fields are [`Value`]s
//! and a wrong shape fails where Python first uses it.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os;
use workflow_core::pyfmt::{int_of_digits, is_decimal, is_digit, py_repr_str};
use workflow_pyvalue::value::{loads, loads_bytes, LoadsBytesError, LoadsError, Value};

use crate::pyops::{
    concatenated, iterate, key_error, require_hashable, subscript, text, truthy, type_error,
};

pub use workflow_core::pyfmt::digest::sha256_hex as sha256;

/// Payload files a target repository needs in order to operate the Workflow.
pub const INSTALL_PROFILE_RUNTIME: &str = "runtime";
/// Everything the frozen conformance suite needs as well.
pub const INSTALL_PROFILE_FULL: &str = "full";
pub const INSTALL_PROFILES: [&str; 2] = [INSTALL_PROFILE_RUNTIME, INSTALL_PROFILE_FULL];

/// Templates that become repository-local state: written once, never replaced.
pub const STATE_TEMPLATES: [&str; 3] = [
    "docs/ai-workflow/WORKFLOW_STATE.json",
    "docs/ai-workflow/WORKFLOW_CONFIG.json",
    "docs/ACTIVE_MILESTONE.md",
];

/// Templates the release owns, installed and drift-checked like payload files: path, category.
pub const RELEASE_TEMPLATES: [(&str, &str); 1] =
    [(".github/workflows/workflow-conformance.yml", "conformance")];

/// Templates contributed as a section to a file the target may already own.
pub const GITIGNORE_TEMPLATE: &str = ".gitignore.workflow-fragment";
pub const CLAUDE_TEMPLATE: &str = "CLAUDE.md";
pub const MERGED_TEMPLATES: [&str; 2] = [GITIGNORE_TEMPLATE, CLAUDE_TEMPLATE];

pub const MANAGER_SCHEMA_VERSION: i64 = 1;

/// The closed detector vocabulary of `manager` schema 1: kind, and the keys its `detect` object
/// carries besides `kind`.
pub const DETECTOR_KINDS: [(&str, &[&str]); 5] = [
    ("state-key", &["key"]),
    ("state-value", &["key", "value"]),
    ("item-governing", &["value"]),
    ("item-phase", &["phases"]),
    ("item-field", &["key", "value"]),
];

/// Release content on disk does not match what its manifest records, or the manifest is wrong.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseIntegrityError {
    pub message: String,
    /// The cause, for `advice`; `None` has no step of its own.
    pub kind: Option<&'static str>,
    /// The release the cause belongs to: a manifest's `workflow_version`, of any type.
    pub version: Value,
    /// A newer Manager may read what this one cannot.
    pub newer_manager: bool,
}

/// Why a function of this module failed.
#[derive(Clone, Debug, PartialEq)]
pub enum ReleaseError {
    Integrity(ReleaseIntegrityError),
    /// Any other Python exception.
    Python(WorkflowError),
}

impl From<WorkflowError> for ReleaseError {
    fn from(error: WorkflowError) -> Self {
        ReleaseError::Python(error)
    }
}

type Result<T> = std::result::Result<T, ReleaseError>;

fn integrity(message: String, kind: &'static str, newer_manager: bool) -> ReleaseError {
    ReleaseError::Integrity(ReleaseIntegrityError {
        message,
        kind: Some(kind),
        version: Value::None,
        newer_manager,
    })
}

fn shape(message: impl std::fmt::Display) -> ReleaseError {
    shape_for(message, false)
}

fn shape_for(message: impl std::fmt::Display, newer_manager: bool) -> ReleaseError {
    let message = format!("manifest `manager` block: {message}");
    integrity(message, "manifest-shape", newer_manager)
}

/// A non-negative `int` of any size, as canonical decimal digits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Natural(String);

impl Natural {
    /// `int(digits)` of a string for which `isdigit()` is true.
    fn parse(digits: &str) -> Result<Self> {
        let parsed = int_of_digits(digits).map_err(|m| WorkflowError::builtin("ValueError", m))?;
        Ok(Natural(parsed))
    }

    pub fn digits(&self) -> &str {
        &self.0
    }
}

impl Ord for Natural {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.0.len(), &self.0).cmp(&(other.0.len(), &other.0))
    }
}

impl PartialOrd for Natural {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// `1.13.0` as `(1, 13, 0)`; anything but digits separated by dots is a shape error.
pub fn parse_version_tuple(version: &Value) -> Result<Vec<Natural>> {
    // `\d` is any Unicode decimal digit.
    let is_number = |part: &str| !part.is_empty() && part.chars().all(is_decimal);
    match version {
        Value::Str(text) if text.split('.').all(is_number) => {
            text.split('.').map(Natural::parse).collect()
        }
        _ => Err(shape(format!(
            "{} is not a version (digits separated by dots)",
            version.py_repr()?
        ))),
    }
}

/// Whether a Manager of version `manager` satisfies `min_manager_version`. A development build
/// (no version, or `.dev` in it) satisfies every minimum.
pub fn manager_version_ok(minimum: Option<&str>, manager: Option<&str>) -> Result<bool> {
    let (Some(minimum), Some(manager)) = (minimum, manager) else {
        return Ok(true);
    };
    if manager.is_empty() || manager.contains(".dev") {
        return Ok(true);
    }
    let have = match parse_version_tuple(&Value::Str(manager.to_owned())) {
        Err(ReleaseError::Integrity(_)) => return Ok(true),
        other => other?,
    };
    Ok(have >= parse_version_tuple(&Value::Str(minimum.to_owned()))?)
}

#[derive(Clone, Debug, PartialEq)]
pub struct DetectorSpec {
    pub kind: &'static str,
    pub key: Option<String>,
    pub value: Value,
    pub phases: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SignalSpec {
    pub name: String,
    pub label: String,
    pub detect: DetectorSpec,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoundarySpec {
    pub posture: String,
    pub undetectable: Option<String>,
    pub signals: Vec<SignalSpec>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PortabilityException {
    pub suite: String,
    pub test: String,
    pub reason: String,
    pub requires: Option<String>,
    pub defect: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conformance {
    /// Suite name to its count, a non-negative integer of any size.
    pub suites: Vec<(String, Value)>,
    pub portability_exceptions: Vec<PortabilityException>,
}

/// A release manifest's validated `manager` block. A field is `None` when the block lacks that
/// item (no data, not "nothing to say").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ManagerBlock {
    pub min_manager_version: Option<String>,
    pub downgrade_boundary: Option<BoundarySpec>,
    pub new_work_only: Option<Vec<String>>,
    pub gate_default_change: Option<String>,
    pub conformance: Option<Conformance>,
}

impl ManagerBlock {
    /// The items a block may carry, in the order a finding names them.
    pub const ITEMS: [&'static str; 4] = [
        "downgrade_boundary",
        "new_work_only",
        "gate_default_change",
        "conformance",
    ];

    pub fn missing_items(&self) -> Vec<&'static str> {
        let missing = [
            self.downgrade_boundary.is_none(),
            self.new_work_only.is_none(),
            self.gate_default_change.is_none(),
            self.conformance.is_none(),
        ];
        let items = Self::ITEMS.into_iter().zip(missing);
        items.filter(|(_, m)| *m).map(|(item, _)| item).collect()
    }
}

fn object<'a>(value: &'a Value, what: &str) -> Result<&'a [(String, Value)]> {
    match value {
        Value::Dict(items) => Ok(items),
        _ => Err(shape(format!("{what} must be an object"))),
    }
}

fn string(value: &Value, what: &str) -> Result<String> {
    match value {
        Value::Str(text) => Ok(text.clone()),
        _ => Err(shape(format!("{what} must be a string"))),
    }
}

fn optional_string(value: Option<&Value>, what: &str) -> Result<Option<String>> {
    match value {
        None | Some(Value::None) => Ok(None),
        Some(value) => string(value, what).map(Some),
    }
}

/// `items[key]` of a checked object.
fn required<'a>(object: &'a Value, key: &str, what: &str) -> Result<&'a Value> {
    object
        .get(key)
        .ok_or_else(|| shape(format!("{what} needs `{key}`")))
}

/// The strings of a list that holds nothing else.
fn strings(value: &Value) -> Option<Vec<String>> {
    let Value::List(items) = value else {
        return None;
    };
    let text = |item: &Value| match item {
        Value::Str(text) => Some(text.clone()),
        _ => None,
    };
    items.iter().map(text).collect()
}

fn detector(raw: &Value, what: &str) -> Result<DetectorSpec> {
    object(raw, what)?;
    let named = required(raw, "kind", what)?;
    let known = DETECTOR_KINDS
        .iter()
        .find(|(kind, _)| matches!(named, Value::Str(name) if name == kind));
    let Some((kind, wanted)) = known else {
        let kinds = DETECTOR_KINDS.map(|(kind, _)| kind).join(", ");
        let message = format!(
            "{what} names the unknown detector kind {}; this Manager knows {kinds} \
             (a newer Manager may know more)",
            named.py_repr()?
        );
        return Err(shape_for(message, true));
    };
    let mut spec = DetectorSpec {
        kind,
        key: None,
        value: Value::None,
        phases: Vec::new(),
    };
    if wanted.contains(&"key") {
        match required(raw, "key", what)? {
            Value::Str(key) if !key.is_empty() => spec.key = Some(key.clone()),
            _ => return Err(shape(format!("{what} `key` must be a non-empty string"))),
        }
    }
    if wanted.contains(&"value") {
        let value = required(raw, "value", what)?;
        if matches!(value, Value::Float(_) | Value::List(_) | Value::Dict(_)) {
            return Err(shape(format!(
                "{what} `value` must be a string, an integer, a boolean or null"
            )));
        }
        if *kind == "item-governing" {
            string(value, &format!("{what} `value`"))?;
        }
        spec.value = value.clone();
    }
    if wanted.contains(&"phases") {
        spec.phases = strings(required(raw, "phases", what)?)
            .filter(|phases| !phases.is_empty())
            .ok_or_else(|| {
                shape(format!(
                    "{what} `phases` must be a non-empty list of strings"
                ))
            })?;
    }
    Ok(spec)
}

/// `[a-z0-9]+(-[a-z0-9]+)*`
fn is_kebab(name: &str) -> bool {
    name.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}

fn boundary(raw: &Value) -> Result<BoundarySpec> {
    let what = "`downgrade_boundary`";
    object(raw, what)?;
    let posture = string(required(raw, "posture", what)?, "`posture`")?;
    let undetectable = optional_string(raw.get("undetectable"), "`undetectable`")?;
    let listed = match raw.get("signals") {
        None => &[][..],
        Some(Value::List(items)) => items,
        Some(_) => return Err(shape("`signals` must be a list")),
    };
    let mut signals = Vec::with_capacity(listed.len());
    for (index, item) in listed.iter().enumerate() {
        let what = format!("signal {index}");
        object(item, &what)?;
        let name = string(required(item, "name", &what)?, &format!("{what} `name`"))?;
        if !is_kebab(&name) {
            let shown = py_repr_str(&name);
            return Err(shape(format!("{what} `name` {shown} is not kebab-case")));
        }
        let label = string(required(item, "label", &what)?, &format!("{what} `label`"))?;
        let detect = detector(
            required(item, "detect", &what)?,
            &format!("{what} `detect`"),
        )?;
        signals.push(SignalSpec {
            name,
            label,
            detect,
        });
    }
    Ok(BoundarySpec {
        posture,
        undetectable,
        signals,
    })
}

fn conformance(raw: &Value) -> Result<Conformance> {
    let what = "`conformance`";
    object(raw, what)?;
    let suites = object(required(raw, "suites", what)?, "`suites`")?;
    for (name, count) in suites {
        if !matches!(count, Value::Int(digits) if !digits.starts_with('-')) {
            let shown = py_repr_str(name);
            return Err(shape(format!(
                "suite {shown} needs a non-negative integer count"
            )));
        }
    }
    let Value::List(listed) = required(raw, "portability_exceptions", what)? else {
        return Err(shape("`portability_exceptions` must be a list"));
    };
    let mut found = Vec::with_capacity(listed.len());
    for (index, item) in listed.iter().enumerate() {
        let what = format!("portability exception {index}");
        object(item, &what)?;
        let field = |key: &str| string(required(item, key, &what)?, &format!("{what} `{key}`"));
        let optional = |key: &str| optional_string(item.get(key), &format!("{what} `{key}`"));
        found.push(PortabilityException {
            suite: field("suite")?,
            test: field("test")?,
            reason: field("reason")?,
            requires: optional("requires")?,
            defect: optional("defect")?,
        });
    }
    Ok(Conformance {
        suites: suites.to_vec(),
        portability_exceptions: found,
    })
}

/// Validates a `manager` block; a wrong shape, an unknown detector kind, another
/// `schema_version` or a bad version string is a `manifest-shape` [`ReleaseIntegrityError`].
pub fn parse_manager_block(raw: &Value) -> Result<ManagerBlock> {
    object(raw, "block")?;
    let schema = match raw.get("schema_version") {
        Some(schema @ Value::Int(_)) => schema,
        _ => return Err(shape("needs an integer `schema_version`")),
    };
    if *schema != Value::int(MANAGER_SCHEMA_VERSION) {
        let message = format!(
            "has schema_version {}, which needs a newer Manager than this one \
             (it reads {MANAGER_SCHEMA_VERSION})",
            text(schema)?
        );
        return Err(shape_for(message, true));
    }
    let min_manager_version = match raw.get("min_manager_version") {
        None | Some(Value::None) => None,
        Some(minimum) => {
            parse_version_tuple(minimum)?;
            Some(text(minimum)?)
        }
    };
    let new_work_only = match raw.get("new_work_only") {
        None | Some(Value::None) => None,
        Some(listed) => Some(
            strings(listed).ok_or_else(|| shape("`new_work_only` must be a list of strings"))?,
        ),
    };
    Ok(ManagerBlock {
        min_manager_version,
        new_work_only,
        gate_default_change: optional_string(
            raw.get("gate_default_change"),
            "`gate_default_change`",
        )?,
        // Unlike the items above, a null here is a wrong shape.
        downgrade_boundary: raw.get("downgrade_boundary").map(boundary).transpose()?,
        conformance: raw.get("conformance").map(conformance).transpose()?,
    })
}

fn block_of(manifest: &Value) -> Result<Option<ManagerBlock>> {
    manifest.get("manager").map(parse_manager_block).transpose()
}

/// The block of a manifest held as bytes, or `None`.
pub fn parse_manifest_manager(manifest: &[u8]) -> Result<Option<ManagerBlock>> {
    let manifest = loads_bytes(manifest).map_err(|error| {
        let text = match error {
            // Python reads such a document, so its `except ValueError` never sees it.
            LoadsBytesError::Loads(e @ LoadsError::OutOfDomain(_)) => {
                return WorkflowError::from_loads_error(&e).into()
            }
            LoadsBytesError::Loads(e) => e.to_string(),
            LoadsBytesError::Unicode(e) => e.to_string(),
            LoadsBytesError::Codec(e) => e.to_string(),
        };
        integrity(
            format!("manifest is not JSON: {text}"),
            "manifest-shape",
            false,
        )
    })?;
    match manifest {
        Value::Dict(_) => block_of(&manifest),
        _ => Err(integrity(
            "manifest is not an object".to_owned(),
            "manifest-shape",
            false,
        )),
    }
}

/// `json.loads(path.read_text())`.
pub(crate) fn read_json(path: &Path) -> std::result::Result<Value, WorkflowError> {
    let text = os::read_text(path).map_err(|error| match error {
        os::ReadTextFail::Os(e) => e.exception(path),
        os::ReadTextFail::Decode(e) => WorkflowError::builtin("UnicodeDecodeError", e.to_string()),
    })?;
    loads(&text).map_err(|e| WorkflowError::from_loads_error(&e))
}

/// One payload, fixture or release-template file, addressed by where it goes in a target.
#[derive(Clone, Debug, PartialEq)]
pub struct Artifact {
    pub target_path: Value,
    pub location: Value,
    pub sha256: Value,
    pub size: Value,
    pub executable: Value,
    pub category: Value,
}

/// The categories a profile installs; `ValueError` for another profile.
fn profile_categories(profile: &Value) -> Result<&'static [&'static str]> {
    match profile {
        Value::Str(name) if name == INSTALL_PROFILE_RUNTIME => Ok(&["distribution"]),
        Value::Str(name) if name == INSTALL_PROFILE_FULL => Ok(&["distribution", "conformance"]),
        _ => Err(WorkflowError::builtin(
            "ValueError",
            format!("unknown install profile {}", profile.py_repr()?),
        )
        .into()),
    }
}

/// One release directory: its manifest and the files the manifest lists.
#[derive(Clone, Debug)]
pub struct Release {
    pub root: PathBuf,
    pub manifest: Value,
    pub version: Value,
    pub upstream: Value,
    pub provenance: Value,
}

impl Release {
    pub fn new(root: &Path) -> Result<Self> {
        let root = os::py_normalize(root);
        let path = os::py_join(&root, Path::new("manifest.json"));
        if !os::py_exists(&path) {
            return Err(WorkflowError::builtin(
                "FileNotFoundError",
                format!("no manifest at {}", os::path_text(&path)),
            )
            .into());
        }
        let manifest = read_json(&path)?;
        Ok(Release {
            version: subscript(&manifest, "workflow_version")?.clone(),
            upstream: subscript(&manifest, "upstream")?.clone(),
            provenance: provenance_of(&manifest),
            root,
            manifest,
        })
    }

    /// The manifest's validated `manager` block. A bad block fails here and not in `new`, so a
    /// release whose data is built into the Manager never fails on it.
    pub fn manager(&self) -> Result<Option<ManagerBlock>> {
        block_of(&self.manifest)
    }

    pub fn artifacts(&self) -> Result<Vec<Artifact>> {
        let mut found = Vec::new();
        for record in iterate(subscript(&self.manifest, "artifacts")?)? {
            found.push(Artifact {
                target_path: subscript(&record, "target_path")?.clone(),
                location: subscript(&record, "location")?.clone(),
                sha256: subscript(&record, "sha256")?.clone(),
                size: subscript(&record, "size")?.clone(),
                executable: subscript(&record, "executable")?.clone(),
                category: subscript(&record, "category")?.clone(),
            });
        }
        Ok(found)
    }

    fn artifacts_of(&self, wanted: &[&str]) -> Result<Vec<Artifact>> {
        let mut found = self.artifacts()?;
        found.retain(|a| matches!(&a.category, Value::Str(c) if wanted.contains(&c.as_str())));
        Ok(found)
    }

    pub fn payload_artifacts(&self, profile: &Value) -> Result<Vec<Artifact>> {
        self.artifacts_of(profile_categories(profile)?)
    }

    pub fn fixture_artifacts(&self) -> Result<Vec<Artifact>> {
        self.artifacts_of(&["host-evidence"])
    }

    pub fn templates(&self) -> Result<Vec<Value>> {
        Ok(iterate(subscript(&self.manifest, "templates")?)?)
    }

    /// Release-owned templates, in the same shape as payload artifacts.
    pub fn release_template_artifacts(&self, profile: &Value) -> Result<Vec<Artifact>> {
        let wanted = profile_categories(profile)?;
        let mut found = Vec::new();
        for record in self.templates()? {
            let target_path = subscript(&record, "target_path")?;
            require_hashable(target_path)?;
            let category = RELEASE_TEMPLATES
                .iter()
                .find(|(path, _)| matches!(target_path, Value::Str(p) if p == path))
                .map(|(_, category)| *category);
            let Some(category) = category.filter(|c| wanted.contains(c)) else {
                continue;
            };
            found.push(Artifact {
                target_path: target_path.clone(),
                location: subscript(&record, "location")?.clone(),
                sha256: subscript(&record, "sha256")?.clone(),
                size: subscript(&record, "size")?.clone(),
                executable: Value::Bool(false),
                category: Value::Str(category.to_owned()),
            });
        }
        Ok(found)
    }

    /// Everything a target installs from the release under `profile`.
    pub fn installable(&self, profile: &Value) -> Result<Vec<Artifact>> {
        let mut found = self.payload_artifacts(profile)?;
        found.extend(self.release_template_artifacts(profile)?);
        Ok(found)
    }

    /// Templates that seed repository-local state, in `STATE_TEMPLATES` order.
    pub fn state_templates(&self) -> Result<Vec<Value>> {
        let templates = self.templates()?;
        let mut paths = Vec::with_capacity(templates.len());
        for template in &templates {
            let path = subscript(template, "target_path")?;
            require_hashable(path)?;
            paths.push(path);
        }
        let found = STATE_TEMPLATES.iter().map(|wanted| {
            paths
                .iter()
                // The last template of a path wins.
                .rposition(|path| matches!(path, Value::Str(p) if p == wanted))
                .map(|index| templates[index].clone())
                .ok_or_else(|| key_error(wanted).into())
        });
        found.collect()
    }

    /// `self.root / location`
    fn path_of(&self, location: &Value) -> Result<PathBuf> {
        match location {
            Value::Str(location) => Ok(os::py_join(&self.root, Path::new(location))),
            _ => Err(type_error(format!(
                "unsupported operand type(s) for /: 'PosixPath' and '{}'",
                location.type_name()
            ))
            .into()),
        }
    }

    pub fn read(&self, location: &Value) -> Result<Vec<u8>> {
        let path = self.path_of(location)?;
        Ok(os::read_bytes(&path).map_err(|e| e.exception(&path))?)
    }

    /// Release bytes, checked against the manifest's digest before they are used.
    pub fn read_verified(&self, location: &Value, expected_sha256: &Value) -> Result<Vec<u8>> {
        let data = self.read(location)?;
        let actual = sha256(&data);
        if matches!(expected_sha256, Value::Str(expected) if *expected == actual) {
            return Ok(data);
        }
        let message = format!(
            "release {} is damaged: {} has digest {}, its manifest records {}",
            text(&self.version)?,
            text(location)?,
            &actual[..12],
            first_twelve(expected_sha256)?
        );
        Err(integrity(message, "damaged", false))
    }

    /// Every manifest entry present on disk with the recorded digest, and nothing else there.
    /// Returns the problems.
    pub fn verify(&self) -> Result<Vec<String>> {
        let mut problems = Vec::new();
        let mut recorded = HashSet::new();
        let artifacts = subscript(&self.manifest, "artifacts")?;
        for record in concatenated(artifacts, subscript(&self.manifest, "templates")?)? {
            let location = subscript(&record, "location")?;
            require_hashable(location)?;
            let path = self.path_of(location)?;
            let shown = text(location)?;
            recorded.insert(shown.clone());
            if !os::py_exists(&path) {
                problems.push(format!("missing: {shown}"));
                continue;
            }
            let data = os::read_bytes(&path).map_err(|e| e.exception(&path))?;
            if *subscript(&record, "sha256")? != Value::Str(sha256(&data)) {
                problems.push(format!("digest mismatch: {shown}"));
            }
            if record.get("executable").is_some_and(truthy) {
                let found = fs::metadata(&path).map_err(|e| os::oserror(&e, Some(&path), None))?;
                if found.permissions().mode() & 0o111 == 0 {
                    problems.push(format!("not executable: {shown}"));
                }
            }
        }
        let mut entries = os::py_rglob_star(&self.root);
        entries.sort_by_cached_key(|entry| os::py_path_sort_key(entry));
        for entry in entries {
            let path = os::py_join(&self.root, &entry);
            let known = entry
                .to_str()
                .is_some_and(|rel| rel == "manifest.json" || recorded.contains(rel));
            // Bytecode of an imported payload module is a build artifact. The whole path counts,
            // so nothing is reported for a release that itself lies below a `__pycache__`.
            let bytecode = path.iter().any(|part| part == "__pycache__");
            if os::py_is_file(&path) && !known && !bytecode {
                let rel = os::path_text(&entry);
                problems.push(format!("untracked file in release: {rel}"));
            }
        }
        Ok(problems)
    }
}

/// `document.get("provenance", {"origin": "upstream"})`: absent before authored releases existed.
pub(crate) fn provenance_of(document: &Value) -> Value {
    let upstream = || {
        let origin = Value::Str("upstream".to_owned());
        Value::Dict(vec![("origin".to_owned(), origin)])
    };
    document.get("provenance").cloned().unwrap_or_else(upstream)
}

/// `str(value[:12])`
fn first_twelve(value: &Value) -> Result<String> {
    match value {
        Value::Str(text) => Ok(text.chars().take(12).collect()),
        Value::List(items) => Ok(text(&Value::List(
            items.iter().take(12).cloned().collect(),
        ))?),
        Value::Dict(_) => Err(WorkflowError::builtin("KeyError", "slice(None, 12, None)").into()),
        _ => Err(type_error(format!(
            "'{}' object is not subscriptable",
            value.type_name()
        ))
        .into()),
    }
}

/// One part of a version: a number sorts before any text.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum VersionPart {
    Number(Natural),
    Text(String),
}

/// `_version_key`: orders versions numerically where they are numeric, textually where not.
pub fn version_key(name: &str) -> Result<Vec<VersionPart>> {
    name.split(['.', '-', '_'])
        .map(|part| {
            // `isdigit()` also takes digits that `int()` refuses, such as a superscript two.
            if !part.is_empty() && part.chars().all(is_digit) {
                Natural::parse(part).map(VersionPart::Number)
            } else {
                Ok(VersionPart::Text(part.to_owned()))
            }
        })
        .collect()
}
