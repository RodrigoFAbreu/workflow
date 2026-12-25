//! Port of `workflow_manager/install.py`: bootstrap, update, verify and uninstall.
//!
//! Release content is replaced; repository-local state is not. Neither operation is atomic:
//! every write can be repeated, so a stopped one is repaired by running it again.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::shutil::samefile;
use workflow_core::pyfmt::{decode_utf8_strict, os, py_strip, splitlines};
use workflow_platform::process::{Interrupted, Interrupts};
use workflow_pyvalue::value::Value;

use crate::compatibility::git_path;
use crate::installation::{
    is_managed, not_managed_text, Installation, InstallationError, INSTALLATION_DIR,
    INSTALLATION_FILE,
};
use crate::pyops::{key_error, require_hashable, subscript, text, truthy, type_error};
use crate::release::{
    sha256, Artifact, Release, ReleaseError, CLAUDE_TEMPLATE, GITIGNORE_TEMPLATE, INSTALL_PROFILES,
};

/// Everything above this marker in a target's CLAUDE.md is the installer's to replace.
pub const CLAUDE_END_MARKER: &str = "<!-- workflow-manager:end -->";
const GITIGNORE: &str = ".gitignore";
const CLAUDE_MD: &str = "CLAUDE.md";

/// The record and the temporary file it is written through.
pub const RECORD_PATH: &str = ".workflow-manager/installation.json";
pub const RECORD_TMP_PATH: &str = ".workflow-manager/installation.json.tmp";

/// Why a path is refused whatever `force` says.
pub const OUTSIDE_DETAIL: &str = "it leads outside the repository";
pub const GIT_DETAIL: &str = "it leads into the repository's .git";
pub const UNKNOWN_GIT_DETAIL: &str = "it is a file, and Git cannot say which folder it names";
pub const DIRECTORY_DETAIL: &str = "a directory is in the way";
pub const FILE_DETAIL: &str = "it is a file, not a directory";

/// One difference between a target and what is expected there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drift {
    pub path: String,
    /// `modified`, `missing`, `unexpected`, `not-executable` or `occupied`.
    pub kind: &'static str,
    pub detail: String,
}

impl Drift {
    pub fn new(path: &str, kind: &'static str, detail: impl Into<String>) -> Self {
        Drift {
            path: path.to_owned(),
            kind,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for Drift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind, self.path)?;
        if !self.detail.is_empty() {
            write!(f, " ({})", self.detail)?;
        }
        Ok(())
    }
}

/// Why a function of this module failed.
#[derive(Clone, Debug, PartialEq)]
pub enum InstallError {
    /// `InstallError` itself.
    Install(String),
    AlreadyManaged(String),
    NotManaged(String),
    TargetNotFound(String),
    NotAGitRepository(String),
    /// The installation record names a profile this Manager lacks.
    UnknownProfile(String),
    Collision {
        message: String,
        collisions: Vec<Drift>,
    },
    Drift {
        message: String,
        drifted: Vec<Drift>,
    },
    // The errors below are no `InstallError` in Python.
    Installation(InstallationError),
    Release(ReleaseError),
    Python(WorkflowError),
    /// Ctrl-C, before anything was written.
    Interrupted,
}

impl From<InstallationError> for InstallError {
    fn from(error: InstallationError) -> Self {
        InstallError::Installation(error)
    }
}

impl From<ReleaseError> for InstallError {
    fn from(error: ReleaseError) -> Self {
        InstallError::Release(error)
    }
}

impl From<WorkflowError> for InstallError {
    fn from(error: WorkflowError) -> Self {
        InstallError::Python(error)
    }
}

impl From<Interrupted> for InstallError {
    fn from(_: Interrupted) -> Self {
        InstallError::Interrupted
    }
}

type Result<T> = std::result::Result<T, InstallError>;

fn collision(opening: &str, collisions: Vec<Drift>) -> InstallError {
    InstallError::Collision {
        message: listing(opening, &collisions),
        collisions,
    }
}

fn listing(opening: &str, found: &[Drift]) -> String {
    let lines: Vec<String> = found.iter().map(Drift::to_string).collect();
    format!("{opening}:\n  {}", lines.join("\n  "))
}

// ---------------------------------------------------------------------------
// Files
// ---------------------------------------------------------------------------

/// `target / rel`
fn below(target: &Path, rel: &str) -> PathBuf {
    os::py_join(target, Path::new(rel))
}

fn read(path: &Path) -> Result<Vec<u8>> {
    Ok(os::read_bytes(path).map_err(|e| e.exception(path))?)
}

fn digest(data: &[u8]) -> Value {
    Value::Str(sha256(data))
}

/// `path.stat().st_mode & 0o111`
fn is_executable(path: &Path) -> Result<bool> {
    let found = fs::metadata(path).map_err(|e| os::oserror(&e, Some(path), None))?;
    Ok(found.permissions().mode() & 0o111 != 0)
}

fn chmod(path: &Path, mode: u32) -> Result<()> {
    let done = fs::set_permissions(path, fs::Permissions::from_mode(mode));
    Ok(done.map_err(|e| os::oserror(&e, Some(path), None))?)
}

fn write(path: &Path, data: &[u8], executable: bool) -> Result<()> {
    os::mkdir_parents_exist_ok(&os::py_parent(path))?;
    os::write_bytes(path, data)?;
    chmod(path, if executable { 0o755 } else { 0o644 })
}

/// Removes a file, then the folders above it that are left empty, up to `stop`.
fn remove(path: &Path, stop: &Path) -> Result<()> {
    fs::remove_file(path).map_err(|e| os::oserror(&e, Some(path), None))?;
    let mut parent = os::py_parent(path);
    // A link to a folder stays: the Manager did not make it.
    while parent != stop
        && os::py_is_dir(&parent)
        && !os::py_is_symlink(&parent)
        && os::scandir_names(&parent)?.is_empty()
    {
        fs::remove_dir(&parent).map_err(|e| os::oserror(&e, Some(&parent), None))?;
        parent = os::py_parent(&parent);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The release, by target path
// ---------------------------------------------------------------------------

/// The artifacts to install by target path, and what a path that is no text does in Python: it
/// stops the first sorting, or else the first join.
struct Incoming {
    files: BTreeMap<String, Artifact>,
    unsortable: Option<WorkflowError>,
    unjoinable: Option<WorkflowError>,
}

impl Incoming {
    fn of(release: &Release, profile: &Value) -> Result<Self> {
        let mut found = Incoming {
            files: BTreeMap::new(),
            unsortable: None,
            unjoinable: None,
        };
        let mut first = None;
        for artifact in release.installable(profile)? {
            require_hashable(&artifact.target_path)?;
            let name = artifact.target_path.type_name();
            let first = *first.get_or_insert(name);
            if name != first {
                let text = format!("'<' not supported between instances of '{name}' and '{first}'");
                found.unsortable.get_or_insert_with(|| type_error(text));
            }
            if let Value::Str(path) = &artifact.target_path {
                found.files.insert(path.clone(), artifact);
            } else {
                let text = format!("unsupported operand type(s) for /: 'PosixPath' and '{name}'");
                found.unjoinable.get_or_insert_with(|| type_error(text));
            }
        }
        Ok(found)
    }

    fn sorted(&self) -> Result<&BTreeMap<String, Artifact>> {
        match &self.unsortable {
            Some(error) => Err(error.clone().into()),
            None => self.joined(),
        }
    }

    fn joined(&self) -> Result<&BTreeMap<String, Artifact>> {
        match &self.unjoinable {
            Some(error) => Err(error.clone().into()),
            None => Ok(&self.files),
        }
    }
}

/// The release's templates that are merged into a file of the target.
struct Templates(Vec<Value>);

impl Templates {
    fn of(release: &Release) -> Result<Self> {
        let templates = release.templates()?;
        for template in &templates {
            require_hashable(subscript(template, "target_path")?)?;
        }
        Ok(Templates(templates))
    }

    fn get(&self, name: &str) -> Result<&Value> {
        let named = |t: &&Value| matches!(t.get("target_path"), Some(Value::Str(p)) if p == name);
        // The last template of a path wins.
        let found = self.0.iter().rev().find(named);
        Ok(found.ok_or_else(|| key_error(name))?)
    }
}

/// The target path of a state template, which is one of `STATE_TEMPLATES`.
fn state_path(template: &Value) -> Result<String> {
    Ok(text(subscript(template, "target_path")?)?)
}

fn state_paths(release: &Release) -> Result<BTreeSet<String>> {
    release.state_templates()?.iter().map(state_path).collect()
}

fn verified(release: &Release, template: &Value) -> Result<Vec<u8>> {
    let location = subscript(template, "location")?;
    Ok(release.read_verified(location, subscript(template, "sha256")?)?)
}

fn verified_artifact(release: &Release, artifact: &Artifact) -> Result<Vec<u8>> {
    Ok(release.read_verified(&artifact.location, &artifact.sha256)?)
}

// ---------------------------------------------------------------------------
// Record entries
// ---------------------------------------------------------------------------

/// `map[key] = value`
fn set(map: &mut Vec<(String, Value)>, key: &str, value: Value) {
    match map.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value,
        None => map.push((key.to_owned(), value)),
    }
}

fn entry<const N: usize>(fields: [(&str, Value); N]) -> Value {
    Value::Dict(fields.map(|(name, value)| (name.to_owned(), value)).into())
}

fn string(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn managed_entry(artifact: &Artifact) -> Value {
    entry([
        ("sha256", artifact.sha256.clone()),
        ("executable", artifact.executable.clone()),
    ])
}

fn generated_entry(sha256: Value, source: &str) -> Value {
    entry([("sha256", sha256), ("source", string(source))])
}

fn sorted(map: &[(String, Value)]) -> BTreeMap<&str, &Value> {
    map.iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect()
}

fn names(map: &[(String, Value)]) -> BTreeSet<String> {
    map.iter().map(|(key, _)| key.clone()).collect()
}

fn holds(map: &[(String, Value)], key: &str) -> bool {
    map.iter().any(|(known, _)| known == key)
}

// ---------------------------------------------------------------------------
// Merged files
// ---------------------------------------------------------------------------

/// `bytes.decode("utf-8")`
fn decoded(data: &[u8]) -> Result<String> {
    Ok(decode_utf8_strict(data)
        .map_err(|e| WorkflowError::builtin("UnicodeDecodeError", e.to_string()))?)
}

/// The ignore lines of a fragment: neither blank nor a comment.
fn ignore_lines(fragment: &str) -> impl Iterator<Item = &str> {
    let lines = splitlines(fragment, false).into_iter();
    lines.filter(|line| {
        let line = py_strip(line);
        !line.is_empty() && !line.starts_with('#')
    })
}

/// The target's `.gitignore` with the Workflow's lines appended, and what was done. Nothing is
/// added when every line is there already.
pub fn merge_gitignore(target: &Path, fragment: &[u8]) -> Result<(Vec<u8>, &'static str)> {
    let path = below(target, GITIGNORE);
    let existing = if os::py_exists(&path) {
        read(&path)?
    } else {
        Vec::new()
    };
    let shown = String::from_utf8_lossy(&existing);
    let present: HashSet<&str> = splitlines(&shown, false).into_iter().collect();
    if ignore_lines(&decoded(fragment)?).all(|line| present.contains(line)) {
        return Ok((existing, "unchanged"));
    }
    if existing.is_empty() {
        return Ok((fragment.to_vec(), "created"));
    }
    let mut merged = existing;
    if !merged.ends_with(b"\n") {
        merged.push(b'\n');
    }
    merged.push(b'\n');
    merged.extend_from_slice(fragment);
    Ok((merged, "appended"))
}

/// The target's `CLAUDE.md` with its managed section replaced, or put above the repository's own
/// text when it has no marker, and what was done.
pub fn merge_claude_md(target: &Path, managed: &[u8]) -> Result<(Vec<u8>, &'static str)> {
    let path = below(target, CLAUDE_MD);
    if !os::py_exists(&path) {
        return Ok((managed.to_vec(), "created"));
    }
    let existing = read(&path)?;
    let text = String::from_utf8_lossy(&existing);
    if let Some((_, tail)) = text.split_once(CLAUDE_END_MARKER) {
        let managed = decoded(managed)?;
        let merged = format!("{}{tail}", managed.trim_end_matches('\n'));
        return Ok((merged.into_bytes(), "replaced"));
    }
    let own = text.trim_start_matches('\n');
    Ok(([managed, b"\n", own.as_bytes()].concat(), "prepended"))
}

/// The part of a `CLAUDE.md` this installer owns, for its digest.
pub fn managed_claude_section(data: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(data);
    match text.split_once(CLAUDE_END_MARKER) {
        Some((head, _)) => format!("{head}{CLAUDE_END_MARKER}").into_bytes(),
        None => data.to_vec(),
    }
}

/// The contribution to the two shared files: the writes, their change lines and the `merged`
/// entries.
struct Merges {
    writes: Vec<PlannedWrite>,
    changes: Vec<String>,
    entries: [(&'static str, Value); 2],
}

/// Decides the merges, writing nothing.
fn plan_merges(target: &Path, release: &Release, templates: &Templates) -> Result<Merges> {
    let mut writes = Vec::new();
    let mut changes = Vec::new();

    let template = templates.get(GITIGNORE_TEMPLATE)?;
    let fragment = verified(release, template)?;
    let (merged, action) = merge_gitignore(target, &fragment)?;
    if action != "unchanged" {
        writes.push(PlannedWrite::file(GITIGNORE, merged, false));
        changes.push(format!("{action} .gitignore workflow entries"));
    }
    let gitignore = entry([
        ("fragment_sha256", subscript(template, "sha256")?.clone()),
        ("action", string(action)),
    ]);

    let managed = verified(release, templates.get(CLAUDE_TEMPLATE)?)?;
    let path = below(target, CLAUDE_MD);
    let before = if os::py_exists(&path) {
        Some(read(&path)?)
    } else {
        None
    };
    let (merged, action) = merge_claude_md(target, &managed)?;
    if before.as_ref() != Some(&merged) {
        writes.push(PlannedWrite::file(CLAUDE_MD, merged, false));
        changes.push(format!("{action} managed CLAUDE.md section"));
    }
    let section = digest(&managed_claude_section(&managed));
    let claude = entry([
        ("managed_section_sha256", section),
        ("action", string(action)),
    ]);
    Ok(Merges {
        writes,
        changes,
        entries: [(GITIGNORE, gitignore), (CLAUDE_MD, claude)],
    })
}

// ---------------------------------------------------------------------------
// Paths that stop an operation
// ---------------------------------------------------------------------------

/// Release paths the repository occupies with something else. A file with the very bytes of the
/// release is none, and a file the record claims is judged as drift; what is not a file always is.
fn collisions(target: &Path, incoming: &Incoming, ours: &BTreeSet<String>) -> Result<Vec<Drift>> {
    let mut found = Vec::new();
    for (rel, artifact) in incoming.sorted()? {
        let path = below(target, rel);
        if !os::py_exists(&path) {
            continue;
        }
        if !os::py_is_file(&path) {
            found.push(Drift::new(rel, "occupied", DIRECTORY_DETAIL));
        } else if !ours.contains(rel) && digest(&read(&path)?) != artifact.sha256 {
            let detail = "the repository has its own file here";
            found.push(Drift::new(rel, "occupied", detail));
        }
    }
    Ok(found)
}

/// Paths that cannot be written whatever `force` says: a path that is not a file, or one below a
/// file. The record and its `.tmp` are looked at too; only a directory is refused there.
fn blocked_paths(target: &Path, mut paths: BTreeSet<String>) -> Vec<Drift> {
    paths.extend([RECORD_PATH, RECORD_TMP_PATH].map(str::to_owned));
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for rel in &paths {
        let path = below(target, rel);
        let mut ancestors = Vec::new();
        let mut at = os::py_normalize(Path::new(rel));
        loop {
            let parent = os::py_parent(&at);
            if parent == at {
                break;
            }
            ancestors.push(os::path_text(&parent));
            at = parent;
        }
        for name in ancestors.into_iter().rev() {
            if name == "." || seen.contains(&name) {
                continue;
            }
            let blocking = below(target, &name);
            if os::py_exists(&blocking) && !os::py_is_dir(&blocking) {
                found.push(Drift::new(&name, "occupied", FILE_DETAIL));
                seen.insert(name);
            }
        }
        let record = rel == RECORD_PATH || rel == RECORD_TMP_PATH;
        let blocked = if record {
            os::py_is_dir(&path)
        } else {
            os::py_exists(&path) && !os::py_is_file(&path)
        };
        if blocked {
            found.push(Drift::new(rel, "occupied", DIRECTORY_DETAIL));
        }
    }
    found
}

/// The resolved folders of the repository's Git data: its own and, for a linked worktree, the
/// common one. `None` when Git cannot answer.
fn git_folders(root: &Path, interrupts: &Interrupts) -> Result<Option<[PathBuf; 2]>> {
    let found = |option| git_path(root, option, interrupts);
    let found = [found("--absolute-git-dir")?, found("--git-common-dir")?];
    let [Some(own), Some(common)] = found else {
        return Ok(None);
    };
    Ok(Some([os::py_realpath(&own)?, os::py_realpath(&common)?]))
}

/// Why the Manager must not touch `rel` once links and `..` are resolved. A path that is only
/// `unlinked` or replaced is not followed itself: its directory is what must be inside.
fn forbidden(
    target: &Path,
    root: &Path,
    git: &[PathBuf],
    rel: &str,
    unlinked: bool,
) -> Result<Option<&'static str>> {
    let path = below(target, rel);
    let name = name_of(&path);
    let (folder, place) = if unlinked && name != Path::new("..") {
        let folder = os::py_realpath(&os::py_parent(&path))?;
        let place = os::py_join(&folder, name);
        (folder, place)
    } else {
        let place = os::py_realpath(&path)?;
        (place.clone(), place)
    };
    if !folder.starts_with(root) {
        return Ok(Some(OUTSIDE_DETAIL));
    }
    // The same file and not the same name: some file systems ignore case. Git data above the
    // target is not looked for: a worktree may stand in there.
    let mut inside = place.ancestors().filter(|p| p.starts_with(root));
    let held = inside.any(|p| git.iter().any(|g| p == g || samefile(p, g)));
    Ok(held.then_some(GIT_DETAIL))
}

/// `path.name` of a normalised path, as it is on disk.
fn name_of(path: &Path) -> &Path {
    let bytes = path.as_os_str().as_bytes();
    if bytes == b"." {
        return Path::new("");
    }
    let name = bytes.rsplit(|b| *b == b'/').next().unwrap_or_default();
    Path::new(std::ffi::OsStr::from_bytes(name))
}

/// The paths that lead outside the target or into its Git data, whatever `force` says. It looks
/// once, before the first write.
fn forbidden_paths(
    target: &Path,
    written: &BTreeSet<String>,
    unlinked: &BTreeSet<String>,
    interrupts: &Interrupts,
) -> Result<Vec<Drift>> {
    let root = os::py_realpath(target)?;
    let folders = git_folders(&root, interrupts)?;
    if folders.is_none() && os::py_is_file(&below(target, ".git")) {
        return Ok(vec![Drift::new(".git", "occupied", UNKNOWN_GIT_DETAIL)]);
    }
    let mut git = vec![os::py_join(&root, Path::new(".git"))];
    git.extend(folders.into_iter().flatten());
    let why = |rel: &String, unlinked| forbidden(target, &root, &git, rel, unlinked);
    let mut found = BTreeMap::new();
    for rel in unlinked {
        found.insert(rel, why(rel, true)?);
    }
    for rel in written {
        let why = why(rel, false)?.or(found.get(rel).copied().flatten());
        found.insert(rel, why);
    }
    let refused = found.into_iter().filter_map(|(rel, why)| Some((rel, why?)));
    Ok(refused
        .map(|(rel, why)| Drift::new(rel, "occupied", why))
        .collect())
}

/// Every path of the release and the files it merges into or creates.
fn all_written(release: &Release, incoming: &Incoming) -> Result<BTreeSet<String>> {
    let mut paths = state_paths(release)?;
    paths.extend(incoming.joined()?.keys().cloned());
    paths.extend([GITIGNORE, CLAUDE_MD].map(str::to_owned));
    Ok(paths)
}

/// The paths an operation writes in place. An existing state file is left alone.
fn written_paths(
    target: &Path,
    release: &Release,
    incoming: &Incoming,
) -> Result<BTreeSet<String>> {
    let mut paths = state_paths(release)?;
    paths.retain(|rel| !os::py_exists(&below(target, rel)));
    paths.extend(incoming.joined()?.keys().cloned());
    paths.extend([GITIGNORE, CLAUDE_MD].map(str::to_owned));
    Ok(paths)
}

/// The collisions, then the blocked paths they do not list. Where both name a path the blocked
/// one is kept, because `force` cannot help it.
fn merge_refusals(collisions: Vec<Drift>, blocked: Vec<Drift>) -> Vec<Drift> {
    // The last one of a path wins.
    let stronger = |d: Drift| match blocked.iter().rev().find(|b| b.path == d.path) {
        Some(blocked) => blocked.clone(),
        None => d,
    };
    let mut merged: Vec<Drift> = collisions.into_iter().map(stronger).collect();
    for d in &blocked {
        if !merged
            .iter()
            .any(|m| (&m.path, m.kind) == (&d.path, d.kind))
        {
            merged.push(d.clone());
        }
    }
    merged
}

// ---------------------------------------------------------------------------
// Drift
// ---------------------------------------------------------------------------

/// What became of the two files the installer contributes a part of.
fn merged_drift(
    target: &Path,
    release: &Release,
    templates: &Templates,
    installation: &Installation,
) -> Result<Vec<Drift>> {
    let mut found = Vec::new();
    let contributed = |name| -> Result<Vec<u8>> {
        let location = subscript(templates.get(name)?, "location")?;
        Ok(release.read(location)?)
    };
    if holds(&installation.merged, GITIGNORE) {
        let fragment = decoded(&contributed(GITIGNORE_TEMPLATE)?)?;
        let path = below(target, GITIGNORE);
        let present = if os::py_is_file(&path) {
            read(&path)?
        } else {
            Vec::new()
        };
        let present = String::from_utf8_lossy(&present);
        let present: HashSet<&str> = splitlines(&present, false).into_iter().collect();
        let gone: Vec<&str> = ignore_lines(&fragment)
            .filter(|line| !present.contains(line))
            .collect();
        if !gone.is_empty() {
            let detail = format!("workflow entries removed: {}", gone.join(", "));
            found.push(Drift::new(GITIGNORE, "modified", detail));
        }
    }
    if holds(&installation.merged, CLAUDE_MD) {
        let expected = managed_claude_section(&contributed(CLAUDE_TEMPLATE)?);
        let path = below(target, CLAUDE_MD);
        if !os::py_is_file(&path) {
            let detail = "the managed section is gone";
            found.push(Drift::new(CLAUDE_MD, "missing", detail));
        } else if managed_claude_section(&read(&path)?) != expected {
            let detail = "the managed section differs from the release's";
            found.push(Drift::new(CLAUDE_MD, "modified", detail));
        }
    }
    Ok(found)
}

/// Every difference between the target and what the record says is there: release files against
/// the release's manifest, state files only by their presence, merged files over the merged part.
pub fn drift(target: &Path, release: &Release) -> Result<Vec<Drift>> {
    let target = &os::py_normalize(target);
    let installation = Installation::read(target)?;
    let manifest = Incoming::of(release, &installation.profile)?;
    let mut found = Vec::new();

    let managed = sorted(&installation.managed);
    for (rel, record) in &managed {
        let path = below(target, rel);
        if !os::py_exists(&path) {
            found.push(Drift::new(rel, "missing", ""));
            continue;
        }
        let data = read(&path)?;
        let expected = match manifest.files.get(*rel) {
            Some(artifact) => &artifact.sha256,
            None => subscript(record, "sha256")?,
        };
        if digest(&data) != *expected {
            found.push(Drift::new(rel, "modified", ""));
        } else if marked_executable(record)? && !is_executable(&path)? {
            found.push(Drift::new(rel, "not-executable", ""));
        }
    }
    for rel in sorted(&installation.generated).into_keys() {
        if !os::py_exists(&below(target, rel)) {
            let detail = "repository-local state was deleted";
            found.push(Drift::new(rel, "missing", detail));
        }
    }
    for rel in manifest
        .joined()?
        .keys()
        .filter(|rel| !managed.contains_key(rel.as_str()))
    {
        if os::py_exists(&below(target, rel)) {
            let detail = "present but not recorded as installed";
            found.push(Drift::new(rel, "unexpected", detail));
        }
    }
    let templates = Templates::of(release)?;
    found.extend(merged_drift(target, release, &templates, &installation)?);
    Ok(found)
}

/// `record.get("executable")`, as a condition
fn marked_executable(record: &Value) -> Result<bool> {
    if !matches!(record, Value::Dict(_)) {
        let name = record.type_name();
        let message = format!("'{name}' object has no attribute 'get'");
        return Err(WorkflowError::builtin("AttributeError", message).into());
    }
    Ok(record.get("executable").is_some_and(truthy))
}

/// The problems of the installation. None means healthy.
pub fn verify(target: &Path, release: &Release) -> Result<Vec<String>> {
    let found = drift(target, release)?;
    let mut problems: Vec<String> = found.iter().map(Drift::to_string).collect();
    problems.extend(release.verify()?.iter().map(|p| format!("release: {p}")));
    let installed = Installation::read(&os::py_normalize(target))?.workflow_version;
    if installed != release.version {
        let version = text(&release.version)?;
        problems.push(match &installed {
            Value::None => format!(
                "version: the installation record has no workflow_version, release {version}"
            ),
            _ => {
                let installed = shown_version(&installed)?;
                format!("version: installed {installed}, release {version}")
            }
        });
    }
    Ok(problems)
}

/// A recorded version as text; an empty one as `''`.
fn shown_version(version: &Value) -> std::result::Result<String, WorkflowError> {
    match version {
        Value::Str(text) if text.is_empty() => Ok("''".to_owned()),
        _ => text(version),
    }
}

// ---------------------------------------------------------------------------
// Bootstrap
// ---------------------------------------------------------------------------

/// A release to install, and the `source` that the record keeps of it (`null` for none).
#[derive(Clone, Copy, Debug)]
pub struct Origin<'a> {
    pub release: &'a Release,
    pub source: &'a Value,
}

fn stamp(now: Option<&str>) -> Value {
    match now.filter(|now| !now.is_empty()) {
        Some(now) => string(now),
        None => Value::Str(SystemClock.utc_now_stamp()),
    }
}

fn is_profile(profile: &Value) -> bool {
    matches!(profile, Value::Str(name) if INSTALL_PROFILES.contains(&name.as_str()))
}

fn unknown_profile(profile: &Value) -> Result<String> {
    Ok(format!("unknown install profile {}", profile.py_repr()?))
}

/// Installs the Workflow into a repository that has never used it. Refuses when the repository
/// has its own file where a release file goes, unless `force` is set.
///
/// A Ctrl-C is looked for once, before the first write.
pub fn bootstrap(
    target: &Path,
    from: Origin<'_>,
    profile: &str,
    force: bool,
    now: Option<&str>,
    interrupts: &Interrupts,
) -> Result<Installation> {
    let release = from.release;
    let target = &os::py_normalize(target);
    let shown = os::path_text(target);
    let profile = string(profile);
    if !is_profile(&profile) {
        return Err(InstallError::Install(unknown_profile(&profile)?));
    }
    if !os::py_is_dir(target) {
        let message = format!("no directory at {shown}");
        return Err(InstallError::TargetNotFound(message));
    }
    if !os::py_exists(&below(target, ".git")) {
        let message = format!("{shown} is not a Git repository");
        return Err(InstallError::NotAGitRepository(message));
    }
    if is_managed(target) {
        // A damaged record reports itself here, with its own remedy.
        let installed = text(&Installation::read(target)?.workflow_version)?;
        return Err(InstallError::AlreadyManaged(format!(
            "{shown} is already managed (workflow {installed} is installed)"
        )));
    }

    let incoming = Incoming::of(release, &profile)?;
    let occupied = if force {
        Vec::new()
    } else {
        collisions(target, &incoming, &BTreeSet::new())?
    };
    let written = written_paths(target, release, &incoming)?;
    let mut refused = forbidden_paths(
        target,
        &written,
        &[RECORD_PATH.to_owned()].into(),
        interrupts,
    )?;
    refused.extend(blocked_paths(target, all_written(release, &incoming)?));
    let occupied = merge_refusals(occupied, refused);
    if !occupied.is_empty() {
        let opening = "refusing to bootstrap: the repository already has its own file at these \
                       release paths";
        return Err(collision(opening, occupied));
    }

    let mut installation =
        Installation::new(release.version.clone(), profile, release.upstream.clone());
    installation.provenance = release.provenance.clone();
    installation.installed_at = stamp(now);
    installation.updated_at = installation.installed_at.clone();
    installation.source = from.source.clone();

    interrupts.check()?;
    // From here to the record nothing looks for a Ctrl-C.
    for (rel, artifact) in &incoming.files {
        let data = verified_artifact(release, artifact)?;
        write(&below(target, rel), &data, truthy(&artifact.executable))?;
        set(&mut installation.managed, rel, managed_entry(artifact));
    }
    let templates = Templates::of(release)?;
    for template in release.state_templates()? {
        let rel = state_path(&template)?;
        let path = below(target, &rel);
        let recorded = subscript(&template, "sha256")?;
        let entry = if os::py_exists(&path) {
            // Never replaced. The template's own bytes are from an earlier run of this bootstrap.
            let existing = digest(&read(&path)?);
            let ours = existing == *recorded;
            generated_entry(existing, if ours { "template" } else { "pre-existing" })
        } else {
            write(&path, &verified(release, &template)?, false)?;
            generated_entry(recorded.clone(), "template")
        };
        set(&mut installation.generated, &rel, entry);
    }
    let merges = plan_merges(target, release, &templates)?;
    for planned in &merges.writes {
        planned.apply(target)?;
    }
    for (rel, entry) in merges.entries {
        set(&mut installation.merged, rel, entry);
    }
    installation.write(target)?;
    Ok(installation)
}

// ---------------------------------------------------------------------------
// Update
// ---------------------------------------------------------------------------

/// One file an operation would write; `path` is relative to the target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedWrite {
    pub path: String,
    /// `None`: the bytes are right and only the executable bit is set (`mode_only`).
    pub data: Option<Vec<u8>>,
    pub executable: bool,
}

impl PlannedWrite {
    fn file(path: &str, data: Vec<u8>, executable: bool) -> Self {
        PlannedWrite {
            path: path.to_owned(),
            data: Some(data),
            executable,
        }
    }

    pub fn mode_only(&self) -> bool {
        self.data.is_none()
    }

    fn apply(&self, target: &Path) -> Result<()> {
        let path = below(target, &self.path);
        match &self.data {
            Some(data) => write(&path, data, self.executable),
            None => chmod(&path, 0o755),
        }
    }
}

/// Something an update keeps, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeftAlone {
    pub path: String,
    pub reason: &'static str,
}

/// Everything [`apply_update`] does, decided and not yet done.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdatePlan {
    pub target: PathBuf,
    pub current: Installation,
    /// The record it would write.
    pub updated: Installation,
    pub profile: Value,
    /// The lines `update` prints, in order.
    pub changes: Vec<String>,
    pub removals: Vec<String>,
    /// Release files, then state templates, then merges.
    pub writes: Vec<PlannedWrite>,
    pub left_alone: Vec<LeftAlone>,
    /// Locally modified release files that a forced update discards.
    pub overwrites: Vec<String>,
}

/// Release files that were edited locally and that this update would lose, measured against the
/// record. A file with the incoming release's bytes is a half-applied update, not an edit.
fn local_modifications(
    target: &Path,
    installation: &Installation,
    incoming: &Incoming,
) -> Result<Vec<Drift>> {
    let mut found = Vec::new();
    for (rel, record) in sorted(&installation.managed) {
        let path = below(target, rel);
        if !os::py_is_file(&path) {
            continue;
        }
        let digest = digest(&read(&path)?);
        let arriving = |rel| incoming.files.get(rel).is_some_and(|a| a.sha256 == digest);
        if digest != *subscript(record, "sha256")? && !arriving(rel) {
            found.push(Drift::new(rel, "modified", ""));
        }
    }
    Ok(found)
}

/// Decides how to move a managed repository to a release, writing nothing. Without a `profile`
/// the recorded one stays.
pub fn plan_update(
    target: &Path,
    from: Origin<'_>,
    profile: Option<&str>,
    force: bool,
    now: Option<&str>,
    interrupts: &Interrupts,
) -> Result<UpdatePlan> {
    let release = from.release;
    let target = &os::py_normalize(target);
    if !is_managed(target) {
        return Err(InstallError::NotManaged(not_managed_text(target)));
    }
    let current = Installation::read(target)?;
    let given = profile.filter(|profile| !profile.is_empty()).map(string);
    let chosen = given.unwrap_or_else(|| current.profile.clone());
    if !is_profile(&chosen) {
        let message = unknown_profile(&chosen)?;
        return Err(match profile {
            None => InstallError::UnknownProfile(message),
            Some(_) => InstallError::Install(message),
        });
    }

    let incoming = Incoming::of(release, &chosen)?;
    let modified = local_modifications(target, &current, &incoming)?;
    if !modified.is_empty() && !force {
        let opening = "refusing to update: these release files were modified locally and would \
                       be overwritten";
        return Err(InstallError::Drift {
            message: listing(opening, &modified),
            drifted: modified,
        });
    }
    let recorded = names(&current.managed);
    let occupied = if force {
        Vec::new()
    } else {
        collisions(target, &incoming, &recorded)?
    };
    let mut leaving = recorded;
    leaving.retain(|rel| !incoming.files.contains_key(rel));
    let mut unlinked = leaving.clone();
    unlinked.insert(RECORD_PATH.to_owned());
    let written = written_paths(target, release, &incoming)?;
    let mut refused = forbidden_paths(target, &written, &unlinked, interrupts)?;
    let mut touched = all_written(release, &incoming)?;
    touched.extend(leaving.iter().cloned());
    refused.extend(blocked_paths(target, touched));
    let occupied = merge_refusals(occupied, refused);
    if !occupied.is_empty() {
        let opening = "refusing to update: this release needs paths the repository is using for \
                       something else";
        return Err(collision(opening, occupied));
    }

    let mut updated = Installation::new(
        release.version.clone(),
        chosen.clone(),
        release.upstream.clone(),
    );
    updated.provenance = release.provenance.clone();
    updated.installed_at = current.installed_at.clone();
    updated.updated_at = stamp(now);
    updated.source = from.source.clone();
    // A path the release took over is no longer repository-local state.
    updated.generated = current.generated.clone();
    updated
        .generated
        .retain(|(rel, _)| !incoming.files.contains_key(rel));
    updated.merged = current.merged.clone();

    let mut changes = Vec::new();
    let mut removals = Vec::new();
    let mut writes = Vec::new();
    let mut left_alone = Vec::new();
    let mut leave = |path: &str, reason| {
        left_alone.push(LeftAlone {
            path: path.to_owned(),
            reason,
        });
    };
    for rel in leaving {
        if os::py_is_file(&below(target, &rel)) {
            changes.push(format!("removed {rel}"));
            removals.push(rel);
        }
    }
    for (rel, artifact) in &incoming.files {
        let path = below(target, rel);
        let data = verified_artifact(release, artifact)?;
        let executable = truthy(&artifact.executable);
        let before = if os::py_is_file(&path) {
            Some(read(&path)?)
        } else {
            None
        };
        if before.as_ref() != Some(&data) {
            let verb = if before.is_none() { "added" } else { "updated" };
            changes.push(format!("{verb} {rel}"));
            writes.push(PlannedWrite::file(rel, data, executable));
        } else if executable && !is_executable(&path)? {
            changes.push(format!("fixed mode {rel}"));
            writes.push(PlannedWrite {
                path: rel.clone(),
                data: None,
                executable: true,
            });
        } else {
            leave(rel, "already identical to the release");
        }
        set(&mut updated.managed, rel, managed_entry(artifact));
    }
    let templates = Templates::of(release)?;
    for template in release.state_templates()? {
        let rel = state_path(&template)?;
        if os::py_exists(&below(target, &rel)) {
            leave(&rel, "repository-local state");
            continue;
        }
        let data = verified(release, &template)?;
        writes.push(PlannedWrite::file(&rel, data, false));
        let recorded = subscript(&template, "sha256")?.clone();
        let entry = generated_entry(recorded, "template");
        set(&mut updated.generated, &rel, entry);
        changes.push(format!("created missing state {rel}"));
    }
    let merges = plan_merges(target, release, &templates)?;
    writes.extend(merges.writes);
    changes.extend(merges.changes);
    for (rel, entry) in merges.entries {
        set(&mut updated.merged, rel, entry);
        leave(rel, "the repository's own text outside the managed entries");
    }
    leave(".ai-review/", "the Workflow's runtime workspace");

    Ok(UpdatePlan {
        target: target.clone(),
        current,
        updated,
        profile: chosen,
        changes,
        removals,
        writes,
        left_alone,
        overwrites: modified.into_iter().map(|d| d.path).collect(),
    })
}

/// Carries out a plan: removals, release files, state templates, merges, and the record last.
///
/// A Ctrl-C is looked for once, before the first of them.
pub fn apply_update(
    plan: &UpdatePlan,
    release: &Release,
    interrupts: &Interrupts,
) -> Result<Installation> {
    if release.version != plan.updated.workflow_version {
        return Err(InstallError::Install(format!(
            "plan is for workflow {}, not {}",
            text(&plan.updated.workflow_version)?,
            text(&release.version)?
        )));
    }
    interrupts.check()?;
    // From here to the record nothing looks for a Ctrl-C.
    for rel in &plan.removals {
        remove(&below(&plan.target, rel), &plan.target)?;
    }
    for planned in &plan.writes {
        planned.apply(&plan.target)?;
    }
    plan.updated.write(&plan.target)?;
    Ok(plan.updated.clone())
}

/// Moves a managed repository to a release: the new record and the changes made.
pub fn update(
    target: &Path,
    from: Origin<'_>,
    profile: Option<&str>,
    force: bool,
    now: Option<&str>,
    interrupts: &Interrupts,
) -> Result<(Installation, Vec<String>)> {
    let plan = plan_update(target, from, profile, force, now, interrupts)?;
    let updated = apply_update(&plan, from.release, interrupts)?;
    Ok((updated, plan.changes))
}

// ---------------------------------------------------------------------------
// Status and uninstall
// ---------------------------------------------------------------------------

/// The header naming a recorded version: a null or empty one by what it is.
pub fn record_head(version: &Value, profile: &Value) -> std::result::Result<String, WorkflowError> {
    let profile = text(profile)?;
    if *version == Value::None {
        return Ok(format!("no workflow_version recorded ({profile} profile)"));
    }
    let version = shown_version(version)?;
    Ok(format!("workflow {version} ({profile} profile)"))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub managed: bool,
    pub workflow_version: Value,
    pub profile: Value,
    pub problems: Vec<String>,
    /// False when there was no release to check against: such an installation is never "clean".
    pub verified: bool,
}

impl Status {
    /// `str(status)`
    pub fn render(&self) -> std::result::Result<String, WorkflowError> {
        if !self.managed {
            return Ok(format!(
                "not a managed repository (no {INSTALLATION_DIR}/{INSTALLATION_FILE})"
            ));
        }
        let head = record_head(&self.workflow_version, &self.profile)?;
        Ok(if !self.problems.is_empty() {
            let (count, problems) = (self.problems.len(), self.problems.join("\n  "));
            format!("{head} — {count} problem(s):\n  {problems}")
        } else if !self.verified {
            format!("{head} — not verified (no release to compare against)")
        } else {
            format!("{head} — clean")
        })
    }
}

pub fn status(target: &Path, release: Option<&Release>) -> Result<Status> {
    let target = &os::py_normalize(target);
    if !is_managed(target) {
        return Ok(Status {
            managed: false,
            workflow_version: Value::None,
            profile: Value::None,
            problems: Vec::new(),
            verified: true,
        });
    }
    let installation = Installation::read(target)?;
    Ok(Status {
        managed: true,
        workflow_version: installation.workflow_version,
        profile: installation.profile,
        problems: match release {
            Some(release) => verify(target, release)?,
            None => Vec::new(),
        },
        verified: release.is_some(),
    })
}

/// Removes the managed files and the installation record, and returns the removed paths.
/// Repository-local state stays.
///
/// A Ctrl-C is looked for once, before the first removal.
pub fn uninstall(target: &Path, interrupts: &Interrupts) -> Result<Vec<String>> {
    let target = &os::py_normalize(target);
    let installation = Installation::read(target)?;
    let managed = names(&installation.managed);
    let refused = forbidden_paths(target, &BTreeSet::new(), &managed, interrupts)?;
    if !refused.is_empty() {
        let opening = "refusing to uninstall: the installation record names paths that the \
                       Manager must not remove";
        return Err(collision(opening, refused));
    }
    interrupts.check()?;
    let mut removed = Vec::new();
    for rel in managed {
        let path = below(target, &rel);
        if os::py_is_file(&path) {
            remove(&path, target)?;
            removed.push(rel);
        }
    }
    os::rmtree_ignore_errors(&below(target, INSTALLATION_DIR));
    Ok(removed)
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
