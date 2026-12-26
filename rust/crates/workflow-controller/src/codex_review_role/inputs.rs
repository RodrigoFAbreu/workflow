//! The files that the reviewer gets: which they are, what is refused, and the copy in the clone.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    oserror, oserror_text, py_is_file, py_join, py_parent, py_realpath, read_bytes, read_text,
    scandir_names, str_units, ReadTextFail,
};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::{
    has_private_key, is_credential_name, shown, string, Cause, MAX_INPUT_BYTES,
    MAX_INPUT_FILE_BYTES, MAX_INPUT_PATHS,
};
use crate::protocol::{self, Digests};
use crate::review::{self, ReviewError};
use crate::runtime::{self, path_repr, Raised};
use crate::value::Value;
use crate::workflow_contract::QueryError;

/// An input that is not copied. The evidence ends with the cause.
#[derive(Clone, Debug)]
pub struct InputRefused {
    pub cause: Cause,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl InputRefused {
    /// The `code` of the Python class `InputRefused`.
    pub const CODE: &'static str = "CodexReviewInputRefused";

    fn new(cause: Cause, message: String, evidence: Vec<(&str, Value)>) -> Self {
        let mut evidence = runtime::evidence(evidence);
        evidence.push(("cause".to_owned(), string(cause.name())));
        InputRefused {
            cause,
            message,
            evidence,
        }
    }
}

/// Why there are no inputs.
#[derive(Clone, Debug)]
pub enum InputError {
    Refused(InputRefused),
    /// Any other Python exception, or a Ctrl-C.
    Other(ReviewError),
}

impl From<InputRefused> for InputError {
    fn from(refusal: InputRefused) -> Self {
        InputError::Refused(refusal)
    }
}

impl From<WorkflowError> for InputError {
    fn from(error: WorkflowError) -> Self {
        InputError::Other(error.into())
    }
}

impl From<QueryError> for InputError {
    fn from(error: QueryError) -> Self {
        InputError::Other(match error {
            QueryError::Refused(error) => error.into(),
            QueryError::Raised(error) => error.into(),
            QueryError::Interrupted => ReviewError::Interrupted,
        })
    }
}

type Result<T, E = InputError> = std::result::Result<T, E>;

/// One file for the reviewer, read once.
#[derive(Clone, Debug)]
pub struct Input {
    /// Relative to the repository.
    pub rel: OsString,
    pub data: Vec<u8>,
    pub mode: u32,
}

/// What the copy of an input must still be after the run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Copied {
    pub mode: u32,
    pub sha256: String,
}

/// The copies, by their path in the clone.
pub type InputManifest = BTreeMap<OsString, Copied>;

/// The parts of a path that Python splits at each `/`.
fn split(rel: &OsStr) -> Vec<&[u8]> {
    rel.as_bytes().split(|byte| *byte == b'/').collect()
}

/// Where the inputs are, and where no input may be.
struct Roots<'a> {
    repository: &'a Path,
    runtime: &'a Path,
}

/// A regular file, its path in the repository first.
type Found = (OsString, PathBuf, u32);

impl Roots<'_> {
    /// The checks that need only the path.
    fn check(&self, rel: &OsStr) -> Result<()> {
        let refuse = |cause, what: &str| {
            let message = format!("the input path {} {what}", path_repr(rel));
            let evidence = vec![("path", string(shown(rel)))];
            Err(InputRefused::new(cause, message, evidence).into())
        };
        let parts = split(rel);
        let has = |name: &str| parts.contains(&name.as_bytes());
        if rel.is_empty() || rel.as_bytes().starts_with(b"/") || has("..") {
            return refuse(Cause::PathEscape, "is absolute or has a '..' component");
        }
        let folder = py_realpath(&py_parent(&py_join(self.repository, Path::new(rel))))?;
        let name = parts.last().copied().unwrap_or_default();
        let resolved = py_join(&folder, Path::new(OsStr::from_bytes(name)));
        let runtime = py_realpath(self.runtime)?;
        if !resolved.starts_with(py_realpath(self.repository)?) || resolved.starts_with(runtime) {
            return refuse(
                Cause::PathEscape,
                "resolves outside the repository or into the Controller's runtime root",
            );
        }
        if has(".git") || has(".gitmodules") {
            return refuse(Cause::Submodule, "is a Git metadata path");
        }
        if is_credential_name(rel.as_bytes()) {
            return refuse(Cause::CredentialInput, "is named like a credential");
        }
        Ok(())
    }

    /// Adds the regular file at `rel`, or those below it.
    fn walk(&self, rel: &OsStr, found: &mut Vec<Found>) -> Result<()> {
        self.check(rel)?;
        let path = py_join(self.repository, Path::new(rel));
        let refuse = |what: &str| {
            let message = format!("the input {} {what}", path_repr(rel));
            let evidence = vec![("path", string(shown(rel)))];
            InputRefused::new(Cause::SpecialFile, message, evidence)
        };
        refuse_nul_path(&path, Some("lstat"))?;
        let info = fs::symlink_metadata(&path).map_err(|error| {
            let problem = oserror_text(&error, Some(&path), None);
            refuse(&format!("cannot be read: {problem}"))
        })?;
        if info.is_file() {
            let mode = info.permissions().mode() & 0o7777;
            found.push((rel.to_owned(), path, mode));
            return Ok(());
        }
        if !info.is_dir() {
            return Err(refuse("is not a regular file or a directory").into());
        }
        let mut names = scandir_names(&path)?;
        names.sort_by_cached_key(|name| str_units(name.as_bytes()));
        for name in names {
            let mut below = rel.to_owned();
            below.push("/");
            below.push(name);
            self.walk(&below, found)?;
        }
        Ok(())
    }
}

/// Reads the files at and below `paths`, which are relative to `root`, after the checks of the names, the
/// kinds, the sizes and the content.
pub fn collect_inputs(root: &Path, runtime_root: &Path, paths: &[String]) -> Result<Vec<Input>> {
    let roots = Roots {
        repository: root,
        runtime: runtime_root,
    };
    let number = |n: u64| Value::Int(n.to_string());
    let mut found = Vec::new();
    for rel in paths {
        roots.walk(OsStr::new(rel), &mut found)?;
    }
    if found.len() > MAX_INPUT_PATHS {
        let message = format!("{} input paths, over {MAX_INPUT_PATHS}", found.len());
        let evidence = vec![("count", number(found.len() as u64))];
        return Err(InputRefused::new(Cause::InputOverBound, message, evidence).into());
    }
    let mut total = 0;
    let mut loaded = Vec::with_capacity(found.len());
    for (rel, path, mode) in found {
        let info = fs::symlink_metadata(&path).map_err(|e| oserror(&e, Some(&path), None))?;
        let size = info.len();
        if size > MAX_INPUT_FILE_BYTES as u64 {
            let message = format!(
                "the input {} is {size} bytes, over {MAX_INPUT_FILE_BYTES}",
                path_repr(&rel)
            );
            let evidence = vec![("path", string(shown(&rel))), ("size", number(size))];
            return Err(InputRefused::new(Cause::InputOverBound, message, evidence).into());
        }
        total += size;
        if total > MAX_INPUT_BYTES as u64 {
            let message = format!("the inputs total over {MAX_INPUT_BYTES} bytes");
            let evidence = vec![("total", number(total))];
            return Err(InputRefused::new(Cause::InputOverBound, message, evidence).into());
        }
        let data = read_bytes(&path).map_err(|error| error.exception(&path))?;
        if has_private_key(&data) {
            let message = format!(
                "the input {} holds a private-key armour line",
                path_repr(&rel)
            );
            let evidence = vec![("path", string(shown(&rel)))];
            return Err(InputRefused::new(Cause::CredentialInput, message, evidence).into());
        }
        loaded.push(Input { rel, data, mode });
    }
    Ok(loaded)
}

/// Writes the inputs into the clone, which is at `clone_rel` in the runtime root.
pub fn copy_inputs(
    runtime_root: &Path,
    clone_rel: &Path,
    inputs: &[Input],
) -> Result<InputManifest, Raised> {
    let mut manifest = InputManifest::new();
    for input in inputs {
        let mut rel = clone_rel.as_os_str().to_owned();
        rel.push("/");
        rel.push(&input.rel);
        let target = runtime::write_bytes(runtime_root, &rel, &input.data)?;
        runtime::chmod(&target, input.mode)?;
        let copied = Copied {
            mode: input.mode,
            sha256: sha256_hex(&input.data),
        };
        manifest.insert(input.rel.clone(), copied);
    }
    Ok(manifest)
}

/// The paths of the inputs, relative to the repository.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Paths {
    /// All of them: the bundle, its changes file and the previous feedback.
    pub all: Vec<String>,
    pub bundle: String,
    pub changes: Option<String>,
}

/// Asks the Workflow for the paths of the inputs. Only a changes file that belongs to the bundle and a
/// feedback file that exists count.
pub fn input_paths(
    root: &Path,
    work_item_id: &str,
    stage: &review::Stage,
    digests: &Digests,
    interrupts: &Interrupts,
) -> Result<Paths> {
    let resolve = |kind| {
        let options = protocol::Options {
            expected_digests: Some(digests),
            ..protocol::Options::new(interrupts)
        };
        protocol::resolve_artifact(root, work_item_id, kind, options)
    };
    let bundle = resolve("review_bundle")?.path;
    let feedback = resolve("review_feedback")?;
    let found = bundle.as_deref().filter(|path| !path.is_empty());
    let found = found.map(|path| {
        let folder = py_join(root, Path::new(path));
        (path, py_join(&folder, Path::new("MANIFEST.md")))
    });
    let Some((bundle, manifest)) = found.filter(|(_, manifest)| py_is_file(manifest)) else {
        let message = format!(
            "the review bundle of {work_item_id} has no MANIFEST.md at {}",
            bundle.as_deref().map_or("None".to_owned(), py_repr_str)
        );
        let evidence = vec![("path", string(bundle.unwrap_or_default()))];
        return Err(InputRefused::new(Cause::SpecialFile, message, evidence).into());
    };
    let text = read_text(&manifest).map_err(|error| match error {
        ReadTextFail::Os(error) => error.exception(&manifest),
        ReadTextFail::Decode(error) => {
            WorkflowError::builtin("UnicodeDecodeError", error.to_string())
        }
    })?;
    let fields = review::parse_manifest(&text);
    let changes = review::changes_file_for(root, bundle, &fields, stage.local_role);
    let mut all = vec![bundle.to_owned()];
    all.extend(changes.clone());
    let feedback = feedback
        .path
        .filter(|path| feedback.exists && !path.is_empty());
    all.extend(feedback);
    Ok(Paths {
        all,
        bundle: bundle.to_owned(),
        changes,
    })
}
