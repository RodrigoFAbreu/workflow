//! Port of `controller/handoff.py`: how a running Controller notices that a newer generation of
//! itself is approved, and what it writes down before it stops.
//!
//! [`detect`] only reads. The caller asks between two jobs, never during one, and on an answer
//! writes [`write_handoff_record`] and ends with exit code 50.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{path_text, py_join, read_bytes};
use workflow_core::pyfmt::py_strip;

use crate::binary_info;
use crate::buildinfo::{validate_build_info, BUILD_INFO_NAME};
use crate::errors::{ControllerError, ErrorKind};
use crate::identity::{
    generation_of, package_commit, read_json_file, run_git, snapshot_error, ControllerIdentity,
    GENERATION_REL_PATH, RUNTIME_KIND_BINARY, RUNTIME_KIND_PACKAGE,
};
use crate::pynum::Num;
use crate::runtime::{evidence, write_json, Raised};
use crate::value::{loads, Value};
use crate::version::{parse_static_version, tag_version};

type Result<T, E = Raised> = std::result::Result<T, E>;

const VERSION_REL_PATH: &str = "pyproject.toml";

/// A newer approved generation. A commit or version that is not known is `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct Handoff {
    pub from_generation: Value,
    pub from_commit: Option<String>,
    pub to_generation: Value,
    pub to_commit: Option<String>,
    pub source_root: PathBuf,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&String>) -> Value {
    value.map_or(Value::None, text)
}

/// The approved generation and commit of a checkout, from its committed `HEAD` only: an uncommitted
/// `GENERATION.json` approves nothing.
fn read_approved_generation(source_root: &Path) -> Result<(Value, String)> {
    let root = path_text(source_root);
    let head = run_git(source_root, &["rev-parse", "HEAD"])?;
    if head.returncode != 0 {
        let stderr = py_strip(&head.stderr);
        return Err(snapshot_error(
            format!("cannot resolve HEAD in the origin source repository at {root} -- {stderr}"),
            vec![
                ("raised_by", text("detect")),
                ("source_root", text(root)),
                ("git_stderr", text(stderr)),
            ],
        ));
    }
    let commit = py_strip(&head.stdout).to_owned();
    let refuse = |message: String, key: &str, value: &str| {
        snapshot_error(
            message,
            vec![
                ("raised_by", text("detect")),
                ("source_root", text(root.clone())),
                ("commit", text(commit.clone())),
                (key, text(value)),
            ],
        )
    };
    let file = format!("HEAD:{GENERATION_REL_PATH}");
    let shown = run_git(source_root, &["show", &file])?;
    if shown.returncode != 0 {
        let message = format!(
            "{file} does not exist in the origin source repository at {root} (commit {commit}) -- \
             cannot resolve the approved generation number"
        );
        return Err(refuse(message, "git_stderr", py_strip(&shown.stderr)));
    }
    let generation = loads(&shown.stdout)
        .map_err(|e| WorkflowError::from_loads_error(&e))
        .and_then(|data| generation_of(&data))
        .map_err(|e| {
            let message = format!(
                "{file} in the origin source repository at {root} (commit {commit}) is malformed \
                 -- cannot resolve the approved generation number"
            );
            refuse(message, "error", e.message())
        })?;
    Ok((generation, commit))
}

/// The version of a checkout's committed `HEAD`: the static one, else the tag-derived one. `None`
/// when there is no valid one, because it is only reported.
pub fn read_committed_version(source_root: &Path) -> Result<Option<String>, WorkflowError> {
    let file = format!("HEAD:{VERSION_REL_PATH}");
    let shown = run_git(source_root, &["show", &file])?;
    if shown.returncode != 0 {
        return Ok(None);
    }
    let version = match parse_static_version(&shown.stdout, &file) {
        Ok(None) => tag_version(source_root, "HEAD").map(Some),
        answer => answer,
    };
    match version {
        Err(e) if e.is_a("ValueError") => Ok(None),
        answer => answer,
    }
}

/// The generation, commit and version of the package that is installed at `package_root` now. The
/// commit is `None` unless the package was built clean. Installing a package approves it.
fn read_installed_generation(package_root: &Path) -> Result<(Value, Option<String>, String)> {
    let read = || -> Result<(Value, Option<String>, String)> {
        let generation_path = py_join(package_root, Path::new(GENERATION_REL_PATH));
        let generation = generation_of(&read_json_file(&generation_path)?)?;
        let package = py_join(package_root, Path::new("controller"));
        let raw = read_json_file(&py_join(&package, Path::new(BUILD_INFO_NAME)))?;
        // The version is compared with itself; one that is not text is refused before that.
        let installed_version = match raw.get("version") {
            Some(Value::Str(version)) => version.as_str(),
            _ => "",
        };
        let build = validate_build_info(&raw, installed_version)?;
        let commit = build
            .source_commit
            .filter(|_| build.source_dirty == Some(false));
        Ok((generation, commit, build.version))
    };
    read().map_err(|e| {
        let caught = ["OSError", "ValueError", "KeyError", "TypeError"];
        if !caught.iter().any(|class| e.is_a(class)) {
            return e;
        }
        let root = path_text(package_root);
        snapshot_error(
            format!(
                "the installed package at {root} cannot be read -- cannot resolve the approved \
                 generation number ({e})"
            ),
            vec![
                ("raised_by", text("detect")),
                ("source_root", text(root)),
                ("error", text(e.to_string())),
            ],
        )
    })
}

/// The same of the program at `path`, from one read of its bytes, which are never run. `None` when
/// they are those of `own_digest`, the program that runs.
fn read_installed_program(
    path: &Path,
    own_digest: Option<&str>,
) -> Result<Option<(Value, Option<String>, String)>> {
    let read = || -> Result<Option<(Value, Option<String>, String)>, WorkflowError> {
        let bytes = read_bytes(path).map_err(|e| e.exception(path))?;
        if Some(sha256_hex(&bytes).as_str()) == own_digest {
            return Ok(None);
        }
        let found = binary_info::find(&bytes)?;
        let commit = match package_commit(&found.build)? {
            Value::Str(commit) => Some(commit),
            _ => None,
        };
        Ok(Some((found.generation, commit, found.version)))
    };
    read().map_err(|e| {
        let shown = path_text(path);
        snapshot_error(
            format!(
                "the installed program at {shown} cannot be read -- cannot resolve the approved \
                 generation number ({})",
                e.message()
            ),
            vec![
                ("raised_by", text("detect")),
                ("source_root", text(shown)),
                ("error", text(e.message())),
            ],
        )
    })
}

/// Python's `approved > pinned` and `approved == pinned` in one answer.
fn compare(approved: &Value, pinned: &Value) -> Result<Ordering, WorkflowError> {
    let numbers = (Num::from_value(approved), Num::from_value(pinned));
    let order = match &numbers {
        (Some(approved), Some(pinned)) => approved.compare(pinned),
        _ => None,
    };
    order.ok_or_else(|| {
        let message = format!(
            "'>' not supported between instances of '{}' and '{}'",
            approved.type_name(),
            pinned.type_name()
        );
        WorkflowError::builtin("TypeError", message)
    })
}

/// Compare the running generation with the approved one, which is read anew on every call: for a
/// `package` runtime the package installed at `source_root`, for a `binary` one the program there,
/// otherwise the committed `HEAD` of the
/// checkout there.
///
/// A newer approved generation is a [`Handoff`], the same one is `None` whatever the commit, and an
/// older one is refused.
pub fn detect(identity: &ControllerIdentity, source_root: &Path) -> Result<Option<Handoff>> {
    let Some(pinned) = &identity.generation else {
        return Err(snapshot_error(
            "detect() requires a pinned identity -- an unpinned process has resolved no \
             generation to compare against"
                .to_owned(),
            vec![
                ("raised_by", text("detect")),
                ("source_kind", text(&identity.source_kind)),
            ],
        ));
    };
    let is_package = identity.runtime_kind == RUNTIME_KIND_PACKAGE;
    let is_program = identity.runtime_kind == RUNTIME_KIND_BINARY;
    let (approved, commit, installed_version) = if is_program {
        let own = identity.tree_digest.as_deref();
        match read_installed_program(source_root, own)? {
            Some((generation, commit, version)) => (generation, commit, Some(version)),
            None => return Ok(None),
        }
    } else if is_package {
        let (generation, commit, version) = read_installed_generation(source_root)?;
        (generation, commit, Some(version))
    } else {
        let (generation, commit) = read_approved_generation(source_root)?;
        (generation, Some(commit), None)
    };
    match compare(&approved, pinned)? {
        Ordering::Equal => Ok(None),
        Ordering::Greater => Ok(Some(Handoff {
            from_generation: pinned.clone(),
            from_commit: identity.source_commit.clone(),
            to_generation: approved,
            to_commit: commit,
            source_root: source_root.to_owned(),
            from_version: Some(identity.version.clone()),
            to_version: if is_package || is_program {
                installed_version
            } else {
                read_committed_version(source_root)?
            },
        })),
        Ordering::Less => {
            let root = path_text(source_root);
            let named = match is_program {
                true => "the installed program",
                false => "the source repository",
            };
            let message = format!(
                "{named} at {root} declares generation {}, older than the running generation {} -- \
                 {named} declares an older generation than the one running",
                approved.py_repr()?,
                pinned.py_repr()?
            );
            Err(
                ControllerError::new(ErrorKind::GenerationHandoffPendingError, message)
                    .with_evidence(evidence(vec![
                        ("source_root", text(root)),
                        ("pinned_generation", pinned.clone()),
                        ("pinned_commit", optional(identity.source_commit.as_ref())),
                        ("approved_generation", approved),
                        ("approved_commit", optional(commit.as_ref())),
                    ]))
                    .into(),
            )
        }
    }
}

/// Write `<runtime_root>/handoff.json` and return the record. The caller says which jobs are
/// complete and which are open, and what command starts the next generation.
pub fn write_handoff_record(
    runtime_root: &Path,
    handoff: &Handoff,
    jobs_complete: &[String],
    jobs_open: &[String],
    next_generation_command: &str,
    now: &str,
) -> Result<Value> {
    let side = |generation: &Value, commit: &Option<String>, version: &Option<String>| {
        Value::Dict(evidence(vec![
            ("generation", generation.clone()),
            ("commit", optional(commit.as_ref())),
            ("version", optional(version.as_ref())),
        ]))
    };
    let sorted = |jobs: &[String]| {
        let mut jobs = jobs.to_vec();
        jobs.sort();
        Value::List(jobs.into_iter().map(Value::Str).collect())
    };
    let h = handoff;
    let record = Value::Dict(evidence(vec![
        ("schema_version", Value::int(1)),
        (
            "running",
            side(&h.from_generation, &h.from_commit, &h.from_version),
        ),
        (
            "approved",
            side(&h.to_generation, &h.to_commit, &h.to_version),
        ),
        ("source_root", text(path_text(&h.source_root))),
        ("detected_at", text(now)),
        ("jobs_complete", sorted(jobs_complete)),
        ("jobs_open", sorted(jobs_open)),
        ("next_generation_command", text(next_generation_command)),
    ]));
    write_json(runtime_root, "handoff.json", &record)?;
    Ok(record)
}
