//! Port of `controller/identity.py`: which Controller code runs, and how that is recorded.
//!
//! What kind of code runs ([`resolve_runtime`]) is decided by the files beside it and, for a
//! checkout, by Git; installer metadata is never asked who installed it.
//!
//! Not here: `materialise`, `pin`, `current` and what only they use. They restart Python from a
//! snapshot of its source files, which a compiled program does not have.

use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    errno_error, oserror, path_text, py_exists, py_is_dir, py_is_file, py_join, py_name,
    py_normalize, py_path_sort_key, py_realpath, py_rglob_star, read_bytes, read_text,
};
use workflow_core::pyfmt::{py_repr_str, py_strip};
use workflow_core::sys_access::executable;

use crate::buildinfo::{
    digest_of_paths, validate_build_info, BUILD_INFO_NAME, BUILD_ORIGIN_RELEASE,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::HostGit;
use crate::gitrepo::target;
use crate::runtime::{evidence, git_exception, read_json, Raised};
use crate::value::{loads, Value};
use crate::version::{
    self, is_semver, package_version, read_text_exception, source_version, value_error, GitText,
};

type Result<T, E = Raised> = std::result::Result<T, E>;

/// What a snapshot of a checkout holds, and what makes the checkout dirty.
pub const SNAPSHOT_DIRS: [&str; 1] = ["controller"];
pub const SNAPSHOT_FILES: [&str; 1] = ["pyproject.toml"];
pub const SOURCE_PIN_NAME: &str = "SOURCE_PIN.json";
pub(crate) const GENERATION_REL_PATH: &str = "controller/GENERATION.json";

/// The variable that a restarted Controller inherits from its parent.
pub const EXEC_HANDOFF_ENV: &str = "WORKFLOW_CONTROLLER_EXEC_HANDOFF";

/// The closed `source_kind` enumeration.
pub const SOURCE_KIND_COMMIT: &str = "commit";
pub const SOURCE_KIND_WORKTREE: &str = "worktree";
pub const SOURCE_KIND_UNPINNED: &str = "unpinned";
pub const SOURCE_KIND_PACKAGE: &str = "package";
/// A checked copy of this program ([`crate::self_copy`]).
pub const SOURCE_KIND_BINARY: &str = "binary";

/// The closed `runtime_kind` enumeration.
pub const RUNTIME_KIND_SOURCE: &str = "source";
pub const RUNTIME_KIND_PACKAGE: &str = "package";
/// This program; Python does not know the kind.
pub const RUNTIME_KIND_BINARY: &str = "binary";
pub const RUNTIME_KIND_UNIDENTIFIED: &str = "unidentified";

pub const GENERATION_SOURCE_PACKAGE: &str = "package";
/// The generation is compiled into the program.
pub const GENERATION_SOURCE_BINARY: &str = "binary";

/// The version of an `unidentified` runtime that has no readable one.
pub const UNKNOWN_VERSION: &str = "unknown";

/// A dict in insertion order.
pub type Dict = Vec<(String, Value)>;

/// What runs, and how it is identified.
#[derive(Clone, Debug)]
pub struct ControllerIdentity {
    /// `None` when unpinned. Otherwise an `int`, or a `bool`: Python's `isinstance` takes both.
    pub generation: Option<Value>,
    pub source_root: PathBuf,
    pub origin_source_root: Option<PathBuf>,
    pub source_kind: String,
    pub source_commit: Option<String>,
    pub tree_digest: Option<String>,
    pub generation_source: Option<String>,
    pub pinned_at: String,
    /// `source` by default in Python: a pin without the field is an old source snapshot.
    pub runtime_kind: String,
    pub version: String,
    /// The `BUILD_INFO.json` of a `package` runtime.
    pub build: Option<Dict>,
    /// Why an `unidentified` runtime is neither of the others.
    pub runtime_reason: Option<String>,
}

impl ControllerIdentity {
    pub fn resolution(&self) -> RuntimeResolution {
        RuntimeResolution {
            runtime_kind: self.runtime_kind.clone(),
            code_root: self.source_root.clone(),
            build: self.build.clone(),
            reason: self.runtime_reason.clone(),
            version: self.version.clone(),
        }
    }
}

/// The answer of [`resolve_runtime`].
#[derive(Clone, Debug)]
pub struct RuntimeResolution {
    pub runtime_kind: String,
    pub code_root: PathBuf,
    /// The validated build info, for `package` only.
    pub build: Option<Dict>,
    /// For `unidentified` only.
    pub reason: Option<String>,
    pub version: String,
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&String>) -> Value {
    value.map_or(Value::None, text)
}

pub(crate) fn snapshot_error(message: String, items: Vec<(&str, Value)>) -> Raised {
    ControllerError::new(ErrorKind::SourceSnapshotError, message)
        .with_evidence(evidence(items))
        .into()
}

/// `git -C <cwd> <args>` in text mode, with the caller's environment.
pub(crate) fn run_git(cwd: &Path, args: &[&str]) -> Result<GitText, WorkflowError> {
    version::run_git(&HostGit::default(), cwd, args).map_err(|e| git_exception(&e))
}

/// The value of [`EXEC_HANDOFF_ENV`], or `None` when it is unset or empty. It stays set: removing
/// it is the entry point's work.
pub fn read_exec_handoff() -> Result<Option<Value>, WorkflowError> {
    let Some(raw) = std::env::var_os(EXEC_HANDOFF_ENV).filter(|raw| !raw.is_empty()) else {
        return Ok(None);
    };
    let raw = String::from_utf8(raw.into_vec()).map_err(|_| {
        WorkflowError::domain_refusal("D-006", format!("{EXEC_HANDOFF_ENV} is not UTF-8"))
    })?;
    match loads(&raw) {
        Ok(value) => Ok(Some(value)),
        Err(e) => Err(WorkflowError::from_loads_error(&e)),
    }
}

/// SHA-256 over the canonical JSON of `{relative path: {"mode", "sha256"}}` for every file below
/// `directory`, but for `SOURCE_PIN.json` at its root. A symlink counts as the file it leads to.
pub fn compute_tree_digest(directory: &Path) -> Result<String, WorkflowError> {
    let directory = py_normalize(directory);
    let mut paths = py_rglob_star(&directory);
    paths.sort_by_cached_key(|path| py_path_sort_key(path));
    let mut entries = Vec::new();
    for rel in paths {
        let path = py_join(&directory, &rel);
        if !py_is_file(&path) || rel == Path::new(SOURCE_PIN_NAME) {
            continue;
        }
        let mode = if executable(&path)? {
            "100755"
        } else {
            "100644"
        };
        let data = read_bytes(&path).map_err(|e| e.exception(&path))?;
        let digest = sha256_hex(&data);
        let value = format!("{{\"mode\":\"{mode}\",\"sha256\":\"{digest}\"}}");
        entries.push((rel, value));
    }
    digest_of_paths(&entries)
}

/// Whether Git reports any change of what a snapshot holds. `--no-optional-locks` keeps the probe
/// from writing into the checkout.
pub fn is_dirty(origin: &Path) -> Result<bool, WorkflowError> {
    let mut args = vec!["--no-optional-locks", "status", "--porcelain", "--"];
    args.extend(SNAPSHOT_DIRS);
    args.extend(SNAPSHOT_FILES);
    Ok(!py_strip(&run_git(origin, &args)?.stdout).is_empty())
}

/// `data["generation"]`, which must be an `int`; a `bool` is one.
pub(crate) fn generation_of(data: &Value) -> Result<Value, WorkflowError> {
    let type_error = |message: String| Err(WorkflowError::builtin("TypeError", message));
    match data {
        Value::Dict(_) => match data.get("generation") {
            Some(generation @ (Value::Int(_) | Value::Bool(_))) => Ok(generation.clone()),
            Some(_) => Err(value_error("generation is not an integer")),
            None => Err(WorkflowError::builtin("KeyError", "'generation'")),
        },
        Value::List(_) => type_error("list indices must be integers or slices, not str".to_owned()),
        Value::Str(_) => type_error("string indices must be integers, not 'str'".to_owned()),
        other => type_error(not_subscriptable(other)),
    }
}

fn not_subscriptable(value: &Value) -> String {
    format!("'{}' object is not subscriptable", value.type_name())
}

/// The generation number in the text of a `GENERATION.json`.
pub fn parse_generation(raw: &str, source_desc: &str) -> Result<Value> {
    loads(raw)
        .map_err(|e| WorkflowError::from_loads_error(&e))
        .and_then(|data| generation_of(&data))
        .map_err(|e| {
            snapshot_error(
                format!("{source_desc} is malformed -- cannot read a generation number"),
                vec![
                    ("raised_by", text("materialise")),
                    ("source", text(source_desc)),
                    ("error", text(e.message())),
                ],
            )
        })
}

/// The generation number of a checkout and where it was read: `head`, or `worktree` when `HEAD` has
/// no `GENERATION.json` at all. A malformed file is refused.
pub fn read_generation(origin: &Path) -> Result<(Value, &'static str)> {
    let at_head = format!("HEAD:{GENERATION_REL_PATH}");
    let shown = run_git(origin, &["show", &at_head])?;
    if shown.returncode == 0 {
        return Ok((parse_generation(&shown.stdout, &at_head)?, "head"));
    }
    let worktree_path = py_join(origin, Path::new(GENERATION_REL_PATH));
    let place = path_text(&worktree_path);
    if !py_exists(&worktree_path) {
        return Err(snapshot_error(
            format!(
                "neither {at_head} nor the worktree file exists -- cannot resolve a generation \
                 number"
            ),
            vec![
                ("raised_by", text("materialise")),
                ("git_stderr", text(py_strip(&shown.stderr))),
                ("worktree_path", text(place)),
            ],
        ));
    }
    let raw = read_text(&worktree_path).map_err(|e| read_text_exception(&worktree_path, e))?;
    Ok((parse_generation(&raw, &place)?, "worktree"))
}

fn build_info_path(code_root: &Path) -> PathBuf {
    py_join(
        &py_join(code_root, Path::new("controller")),
        Path::new(BUILD_INFO_NAME),
    )
}

/// `None` when `code_root` is the top of a Git work tree that tracks `controller/__init__.py`,
/// otherwise why not. That `git` cannot be run is such an answer, not an error.
pub fn source_probe_failure(code_root: &Path) -> Result<Option<String>, WorkflowError> {
    let code_root = py_normalize(code_root);
    let shown = path_text(&code_root);
    let probe = || -> Result<Option<String>, WorkflowError> {
        let toplevel = run_git(&code_root, &["rev-parse", "--show-toplevel"])?;
        if toplevel.returncode != 0 {
            let stderr = py_strip(&toplevel.stderr);
            return Ok(Some(format!("{shown} is not a Git work tree: {stderr}")));
        }
        let top = Path::new(py_strip(&toplevel.stdout));
        if py_realpath(top)? != py_realpath(&code_root)? {
            return Ok(Some(format!(
                "the Git work tree containing {shown} has its top level at {}, not {shown}",
                path_text(top)
            )));
        }
        let args = ["ls-files", "--error-unmatch", "controller/__init__.py"];
        let tracked = run_git(&code_root, &args)?;
        Ok((tracked.returncode != 0).then(|| {
            format!("controller/__init__.py is not tracked in the Git checkout at {shown}")
        }))
    };
    match probe() {
        Err(e) if e.is_a("OSError") => Ok(Some(format!(
            "git could not be run to confirm {shown} is a source checkout ({}){}",
            e.message(),
            target::left_out("git", &target::folders_around(&code_root))?
        ))),
        answer => answer,
    }
}

/// The version of an `unidentified` runtime, only to report it: that of the first reader that has
/// one.
pub fn best_effort_version(code_root: &Path) -> Result<String, WorkflowError> {
    for reader in [source_version, package_version] {
        match reader(code_root) {
            Err(e) if e.is_a("ValueError") => {}
            answer => return answer,
        }
    }
    Ok(UNKNOWN_VERSION.to_owned())
}

/// `json.loads(path.read_bytes())`.
pub(crate) fn read_json_file(path: &Path) -> Result<Value> {
    let missing = || oserror(&errno_error(2), Some(path), None).into();
    read_json(path)?.ok_or_else(missing)
}

/// Classify the code at `code_root` as `package`, `source` or `unidentified`.
///
/// Build info beside a `.git` is ambiguous, so it is `unidentified` before anything is read. Build
/// info alone means `package` when it is valid and agrees with the distribution's metadata; a
/// `.git` alone means `source` when Git confirms it and a version is found.
pub fn resolve_runtime(code_root: &Path) -> Result<RuntimeResolution, WorkflowError> {
    let code_root = py_normalize(code_root);
    let shown = path_text(&code_root);
    let answer = |kind: &str, build, version| RuntimeResolution {
        runtime_kind: kind.to_owned(),
        code_root: code_root.clone(),
        build,
        reason: None,
        version,
    };
    let unidentified = |reason: String| {
        Ok(RuntimeResolution {
            reason: Some(reason),
            ..answer(
                RUNTIME_KIND_UNIDENTIFIED,
                None,
                best_effort_version(&code_root)?,
            )
        })
    };
    let build_path = build_info_path(&code_root);
    let build_shown = path_text(&build_path);
    let has_build_info = build_path.symlink_metadata().is_ok();
    let has_git = py_join(&code_root, Path::new(".git"))
        .symlink_metadata()
        .is_ok();

    if has_build_info && has_git {
        return unidentified(format!(
            "source checkout {shown} contains controller/{BUILD_INFO_NAME}; delete it to run from \
             source"
        ));
    }
    if has_build_info {
        let package_version = match package_version(&code_root) {
            Err(e) if e.is_a("ValueError") => {
                return unidentified(format!(
                    "the installed package at {shown} has no readable distribution metadata: {}",
                    e.message()
                ))
            }
            answer => answer?,
        };
        let invalid =
            |e: &dyn std::fmt::Display| format!("{build_shown} is not valid build info: {e}");
        let raw = match read_json_file(&build_path) {
            Ok(raw) => raw,
            Err(Raised::Exception(e)) if !e.is_a("OSError") && !e.is_a("ValueError") => {
                return Err(e)
            }
            Err(e) => return unidentified(invalid(&e)),
        };
        if let Some(Value::Str(recorded)) = raw.get("version") {
            if *recorded != package_version {
                return unidentified(format!(
                    "the installed package at {shown} is partially upgraded: its distribution \
                     metadata says {package_version} but {build_shown} says {recorded} (does not \
                     match)"
                ));
            }
        }
        return match validate_build_info(&raw, &package_version) {
            Ok(build) => {
                let build = Some(build.to_dict());
                Ok(answer(RUNTIME_KIND_PACKAGE, build, package_version))
            }
            Err(e) => unidentified(invalid(&e.message())),
        };
    }
    if has_git {
        if let Some(failure) = source_probe_failure(&code_root)? {
            return unidentified(failure);
        }
        return match source_version(&code_root) {
            Ok(version) => Ok(answer(RUNTIME_KIND_SOURCE, None, version)),
            Err(e) if e.is_a("ValueError") => unidentified(format!(
                "the source checkout at {shown} has no readable version: {}",
                e.message()
            )),
            Err(e) => Err(e),
        };
    }
    unidentified(format!(
        "{shown} is neither an installed workflow-controller package (no \
         controller/{BUILD_INFO_NAME}) nor a Git checkout"
    ))
}

/// `build[key]`.
fn item<'a>(build: &'a Dict, key: &str) -> Result<&'a Value, WorkflowError> {
    let found = build.iter().find(|(name, _)| name == key);
    found
        .map(|(_, value)| value)
        .ok_or_else(|| WorkflowError::builtin("KeyError", py_repr_str(key)))
}

/// A package's commit, which identifies it only when it was built clean.
pub fn package_commit(build: &Dict) -> Result<Value, WorkflowError> {
    Ok(match item(build, "source_dirty")? {
        Value::Bool(false) => item(build, "source_commit")?.clone(),
        _ => Value::None,
    })
}

/// The arguments of `_runtime_block`.
#[derive(Clone, Copy, Debug)]
pub struct RuntimeBlock<'a> {
    pub runtime_kind: &'a str,
    pub version: &'a str,
    pub source_kind: &'a str,
    pub source_commit: Option<&'a String>,
    pub tree_digest: Option<&'a String>,
    pub build: Option<&'a Dict>,
    pub generation: Option<&'a Value>,
}

/// The `controller_runtime` block of the records.
pub fn runtime_block(block: &RuntimeBlock) -> Value {
    let build = |key: &str| {
        let found = block.build.and_then(|build| item(build, key).ok());
        found.cloned().unwrap_or(Value::None)
    };
    Value::Dict(evidence(vec![
        ("runtime_kind", text(block.runtime_kind)),
        ("version", text(block.version)),
        ("source_kind", text(block.source_kind)),
        ("source_commit", optional(block.source_commit)),
        ("tree_digest", optional(block.tree_digest)),
        ("package_digest", build("package_digest")),
        ("build_origin", build("build_origin")),
        ("release_tag", build("release_tag")),
        (
            "generation",
            block.generation.cloned().unwrap_or(Value::None),
        ),
    ]))
}

/// The `controller_runtime` block of `ident`. Nothing validates a record against it.
pub fn runtime_record(ident: &ControllerIdentity) -> Value {
    runtime_block(&RuntimeBlock {
        runtime_kind: &ident.runtime_kind,
        version: &ident.version,
        source_kind: &ident.source_kind,
        source_commit: ident.source_commit.as_ref(),
        tree_digest: ident.tree_digest.as_ref(),
        build: ident.build.as_ref(),
        generation: ident.generation.as_ref(),
    })
}

/// The first twelve characters of a commit; `None` for an empty one.
pub fn short(commit: Option<&str>) -> Option<String> {
    let commit = commit.filter(|commit| !commit.is_empty())?;
    Some(commit.chars().take(12).collect())
}

/// `f"{build[key][:12]}"`. A pin's copy of the build info is not validated, so any type is possible.
fn build_prefix(build: &Dict, key: &str) -> Result<String, WorkflowError> {
    match item(build, key)? {
        Value::Str(value) => Ok(value.chars().take(12).collect()),
        Value::List(items) => Value::List(items.iter().take(12).cloned().collect()).py_repr(),
        Value::Dict(_) => Err(WorkflowError::builtin("KeyError", "slice(None, 12, None)")),
        other => Err(WorkflowError::builtin(
            "TypeError",
            not_subscriptable(other),
        )),
    }
}

/// `bool(value)` of a JSON value.
fn is_true(value: &Value) -> bool {
    match value {
        Value::None => false,
        Value::Bool(value) => *value,
        Value::Int(value) => value != "0",
        Value::Float(value) => *value != 0.0,
        Value::Str(value) => !value.is_empty(),
        Value::List(items) => !items.is_empty(),
        Value::Dict(items) => !items.is_empty(),
        Value::Temporal(_) => true,
    }
}

/// `str(value)`.
fn shown(value: &Value) -> Result<String, WorkflowError> {
    match value {
        Value::Str(text) => Ok(text.clone()),
        other => other.py_repr(),
    }
}

/// One line that names what runs, for `--version` and `status`. Git is asked only for an unpinned
/// checkout, whether it is dirty.
pub fn describe_runtime(ident: &ControllerIdentity) -> Result<String, WorkflowError> {
    let kind = ident.runtime_kind.as_str();
    if let (RUNTIME_KIND_PACKAGE | RUNTIME_KIND_BINARY, Some(build)) = (kind, &ident.build) {
        let commit = match item(build, "source_commit")? {
            commit if !is_true(commit) => "None".to_owned(),
            _ => build_prefix(build, "source_commit")?,
        };
        if *item(build, "build_origin")? == text(BUILD_ORIGIN_RELEASE) {
            let tag = shown(item(build, "release_tag")?)?;
            if kind == RUNTIME_KIND_BINARY {
                return Ok(format!("binary (release {tag}; built from {commit})"));
            }
            return Ok(format!(
                "package (release {tag}; built from {commit}; package {})",
                build_prefix(build, "package_digest")?
            ));
        }
        return Ok(match item(build, "source_dirty")? {
            Value::None => format!("{kind} (local build, unknown provenance)"),
            dirty if is_true(dirty) => {
                format!("{kind} (local build from {commit}, uncommitted changes)")
            }
            _ => format!("{kind} (local build from {commit})"),
        });
    }
    if ident.runtime_kind == RUNTIME_KIND_SOURCE {
        let checkout = ident
            .origin_source_root
            .as_ref()
            .unwrap_or(&ident.source_root);
        let dirty = if ident.source_kind == SOURCE_KIND_UNPINNED {
            match is_dirty(checkout) {
                Err(e) if e.is_a("OSError") => false,
                answer => answer?,
            }
        } else {
            ident.source_kind == SOURCE_KIND_WORKTREE
        };
        let at = short(ident.source_commit.as_deref()).map_or(String::new(), |c| format!(" @ {c}"));
        let suffix = if dirty { ", uncommitted changes" } else { "" };
        return Ok(format!("source ({}{at}{suffix})", path_text(checkout)));
    }
    let reason = ident
        .runtime_reason
        .as_deref()
        .filter(|reason| !reason.is_empty());
    Ok(format!(
        "unidentified ({})",
        reason.unwrap_or("no runtime identity could be established")
    ))
}

/// Whether the snapshot at `dest` still holds what its name, `expected_digest` and its own
/// `SOURCE_PIN.json` say.
pub fn verify_snapshot_directory(dest: &Path, expected_digest: &str) -> Result<bool> {
    if !py_is_dir(dest) {
        return Ok(false);
    }
    if compute_tree_digest(dest)? != expected_digest || py_name(dest) != expected_digest {
        return Ok(false);
    }
    match read_json(&py_join(dest, Path::new(SOURCE_PIN_NAME)))? {
        None | Some(Value::None) => Ok(false),
        Some(pin @ Value::Dict(_)) => Ok(pin.get("tree_digest") == Some(&text(expected_digest))),
        Some(other) => {
            let message = format!("'{}' object has no attribute 'get'", other.type_name());
            Err(WorkflowError::builtin("AttributeError", message).into())
        }
    }
}

/// The generation number of a snapshot that was copied from an installed package.
pub fn read_package_generation(snapshot: &Path) -> Result<Value> {
    let path = py_join(snapshot, Path::new(GENERATION_REL_PATH));
    let raw = match read_text(&path).map_err(|e| read_text_exception(&path, e)) {
        Ok(raw) => raw,
        Err(e) if e.is_a("OSError") => {
            return Err(snapshot_error(
                format!(
                    "the installed package has no readable {GENERATION_REL_PATH} -- cannot \
                     resolve a generation number"
                ),
                vec![
                    ("raised_by", text("materialise")),
                    ("path", text(path_text(&path))),
                    ("error", text(e.message())),
                ],
            ))
        }
        Err(e) => return Err(e.into()),
    };
    parse_generation(
        &raw,
        &format!("the installed package's {GENERATION_REL_PATH}"),
    )
}

/// The version that a snapshot's pin records: a package's own build info, or a checkout's static
/// version, else the one that the origin's tags give at `commit` (`HEAD` without one).
pub fn snapshot_version(
    snapshot: &Path,
    runtime_kind: &str,
    origin: &Path,
    commit: Option<&str>,
) -> Result<String> {
    let find = || -> Result<String> {
        if runtime_kind != RUNTIME_KIND_PACKAGE {
            let rev = commit.filter(|commit| !commit.is_empty()).unwrap_or("HEAD");
            return Ok(match version::static_pyproject_version(snapshot)? {
                Some(version) => version,
                None => version::tag_version(origin, rev)?,
            });
        }
        let path = build_info_path(snapshot);
        let place = path_text(&path);
        let raw = read_json_file(&path).map_err(|e| {
            if e.is_a("OSError") || e.is_a("ValueError") {
                value_error(format!("cannot read {place}: {e}")).into()
            } else {
                e
            }
        })?;
        match raw.get("version") {
            Some(Value::Str(version)) if is_semver(version) => Ok(version.clone()),
            other => Err(value_error(format!(
                "{place} version is {}, not MAJOR.MINOR.PATCH",
                other.unwrap_or(&Value::None).py_repr()?
            ))
            .into()),
        }
    };
    find().map_err(|e| {
        if !e.is_a("ValueError") {
            return e;
        }
        snapshot_error(
            format!("cannot resolve the snapshot's version: {e}"),
            vec![
                ("raised_by", text("materialise")),
                ("snapshot", text(path_text(snapshot))),
                ("error", text(e.to_string())),
            ],
        )
    })
}

/// The version that a pin records. There is no fallback: every pin has one.
pub fn pinned_version(data: &Value, source_root: &Path) -> Result<String> {
    let value = data.get("version").unwrap_or(&Value::None);
    match value {
        Value::Str(version) if is_semver(version) => Ok(version.clone()),
        _ => {
            let root = path_text(source_root);
            Err(snapshot_error(
                format!(
                    "the snapshot at {root} records no valid version in {SOURCE_PIN_NAME} ({}) -- \
                     re-run from the origin to re-materialise it",
                    value.py_repr()?
                ),
                vec![
                    ("raised_by", text("pin")),
                    ("source_root", text(root)),
                    ("version", value.clone()),
                ],
            ))
        }
    }
}

/// Refuse a package that no commit identifies, unless `allow_dirty`: one built from uncommitted
/// changes or without provenance.
pub fn refuse_unverifiable_package(origin: &Path, build: &Dict, allow_dirty: bool) -> Result<()> {
    refuse_unverifiable_build(origin, RUNTIME_KIND_PACKAGE, build, allow_dirty)
}

/// [`refuse_unverifiable_package`] for an installation of this `kind`: a package or a program.
pub fn refuse_unverifiable_build(
    origin: &Path,
    kind: &str,
    build: &Dict,
    allow_dirty: bool,
) -> Result<()> {
    let source_dirty = item(build, "source_dirty")?;
    let cause = match source_dirty {
        Value::Bool(false) => return Ok(()),
        _ if allow_dirty => return Ok(()),
        Value::Bool(true) => "built from uncommitted changes",
        _ => "built without verifiable source provenance",
    };
    let origin = path_text(origin);
    let what = if kind == RUNTIME_KIND_BINARY {
        "program"
    } else {
        "package"
    };
    Err(ControllerError::new(
        ErrorKind::DirtyControllerSourceError,
        format!(
            "the installed {what} at {origin} was {cause} -- pass --allow-dirty-source to run it"
        ),
    )
    .with_evidence(evidence(vec![
        ("origin_source_root", text(origin)),
        ("runtime_kind", text(kind)),
        ("source_dirty", source_dirty.clone()),
    ]))
    .into())
}
