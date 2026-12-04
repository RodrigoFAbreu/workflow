//! The file-IO layer of `workflow_fingerprint.py` that reaches no git (port step
//! 2b-i, D-004): the bundle and feedback directory layout, the `REJECTED` marker,
//! the flat-to-scoped relocation and the withdrawal of a bundle. The pure layer is
//! [`crate::fingerprint`]; the functions that run git are step 2c's.
//!
//! Every function names the Python function it ports (`scripts/workflow_fingerprint.py`
//! of Workflow 2.29.17 on CPython 3.14). Paths are `repo_root`-relative `Path`s as
//! pathlib spells them ([`py_join`]); the Python behaviours of `os`, `pathlib` and
//! `shutil` that these functions use are in [`crate::pyfmt::os`] and
//! [`crate::pyfmt::shutil`]. JSON is read only through the one reader (D-011).
//! See `docs/FINGERPRINT_IO.md`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::errors::WorkflowError;
use crate::fingerprint::{validate_repo_relative_path_grammar, validate_work_item_id};
use crate::fingerprint_constants as c;
use crate::ids::IdSource;
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, oserror, oserror_repr, path_text, py_exists, py_is_dir, py_is_file,
    py_is_symlink, py_join, py_parent, py_path_sort_key, py_realpath, py_rglob_star, read_bytes,
    read_text, scandir_names, str_units, units_path, write_text, ReadTextFail,
};
use crate::pyfmt::{py_repr_list, py_repr_str, py_repr_value, py_strip, shutil};
use crate::pyjson::{loads_bytes, LoadsBytesError, LoadsError};

pub type Fallible<T> = Result<T, WorkflowError>;

fn err(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}

fn valid_id(work_item_id: &str) -> Fallible<()> {
    validate_work_item_id(&Value::String(work_item_id.to_owned()))
}

fn rel(parts: &[&str]) -> PathBuf {
    parts
        .iter()
        .fold(PathBuf::from("."), |acc, p| py_join(&acc, Path::new(p)))
}

/// `literal_pathspec_env()`: `os.environ` minus the global pathspec modes git
/// refuses to combine with `--literal-pathspecs`, in environment order.
pub fn literal_pathspec_env() -> Vec<(OsString, OsString)> {
    without_conflicting_pathspec_modes(std::env::vars_os())
}

fn without_conflicting_pathspec_modes(
    vars: impl Iterator<Item = (OsString, OsString)>,
) -> Vec<(OsString, OsString)> {
    vars.filter(|(key, _)| {
        !c::CONFLICTING_PATHSPEC_ENV
            .iter()
            .any(|k| key.as_os_str() == std::ffi::OsStr::new(k))
    })
    .collect()
}

/// `_validate_repo_relative_file(repo_root, field_name, value)`: the grammar, then no symlink
/// at any component, an existing regular file, and a resolved path inside the resolved root.
/// Returns `repo_root / value`.
pub fn validate_repo_relative_file(
    repo_root: &Path,
    field_name: &str,
    value: &str,
) -> Fallible<PathBuf> {
    validate_repo_relative_path_grammar(field_name, value)?;
    let canonical_root = py_realpath(repo_root)?;
    let mut current = py_join(repo_root, Path::new("."));
    for part in value.split('/') {
        current = py_join(&current, Path::new(part));
        if py_is_symlink(&current) {
            return Err(err(
                "InvalidPlanStageMetadataPathError",
                format!("{field_name} {} names a symlink", py_repr_str(value)),
            ));
        }
    }
    let full = py_join(repo_root, Path::new(value));
    if !py_is_file(&full) {
        return Err(err(
            "InvalidPlanStageMetadataPathError",
            format!(
                "{field_name} {} does not exist as a regular file",
                py_repr_str(value)
            ),
        ));
    }
    let resolved = py_realpath(&full)?;
    if resolved != canonical_root && !resolved.starts_with(&canonical_root) {
        return Err(err(
            "InvalidPlanStageMetadataPathError",
            format!(
                "{field_name} {} resolves outside the repository root",
                py_repr_str(value)
            ),
        ));
    }
    Ok(full)
}

/// `InvalidBundleStageError` for a `stage` that is not one of [`c::GENERATION_STAGES`]
/// (`stage` is the value as given, any JSON type).
pub fn unknown_bundle_stage(stage: &Value) -> WorkflowError {
    let mut sorted: Vec<String> = c::GENERATION_STAGES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    sorted.sort();
    err(
        "InvalidBundleStageError",
        format!(
            "unknown bundle stage {} -- expected one of {} or None",
            py_repr_value(stage),
            py_repr_list(&sorted)
        ),
    )
}

/// `resolve_bundle_dir(repo_root, work_item_id, *, stage=None)`, repo-root-relative.
pub fn resolve_bundle_dir(
    repo_root: &Path,
    work_item_id: &str,
    stage: Option<&str>,
) -> Fallible<PathBuf> {
    valid_id(work_item_id)?;
    if let Some(s) = stage {
        if !c::GENERATION_STAGES.contains(&s) {
            return Err(unknown_bundle_stage(&Value::String(s.to_owned())));
        }
    }
    let scoped_root = rel(&[".ai-review", work_item_id]);
    let scoped = py_join(&scoped_root, Path::new("current"));
    if stage.is_some_and(|s| c::SCOPED_BY_CONSTRUCTION_STAGES.contains(&s)) {
        return Ok(scoped);
    }
    if py_is_dir(&py_join(repo_root, &scoped_root)) {
        return Ok(scoped);
    }
    Ok(rel(&[".ai-review", "current"]))
}

fn undecidable(message: String) -> WorkflowError {
    err("FeedbackLayoutUndecidableError", message)
}

/// `_load_feedback_layout_work_items(repo_root)`: the `work_items` map of the live
/// `WORKFLOW_STATE.json`, `None` when there is no state file.
pub fn load_feedback_layout_work_items(repo_root: &Path) -> Fallible<Option<Map<String, Value>>> {
    let state_path = py_join(repo_root, Path::new("docs/ai-workflow/WORKFLOW_STATE.json"));
    let shown = path_text(&state_path);
    if py_is_symlink(&state_path) {
        return Err(undecidable(format!(
            "{shown} is a symlink -- refusing to follow it"
        )));
    }
    let raw = match read_bytes(&state_path) {
        Ok(raw) => raw,
        Err(f) if f.err.raw_os_error() == Some(2) => return Ok(None),
        Err(f) => {
            return Err(undecidable(format!(
                "{shown} is unreadable: {}",
                f.text(&state_path)
            )))
        }
    };
    // `except (ValueError, UnicodeDecodeError)`: a decode error (UTF-8, UTF-16/32 codec, BOM), a
    // JSON syntax error and the integer digit limit are all caught; a value the reader refuses
    // (D-006, D-007) is not Python's.
    let data = match loads_bytes(&raw) {
        Ok(v) => v,
        Err(LoadsBytesError::Unicode(e)) => {
            return Err(undecidable(format!("{shown} is not valid JSON: {e}")))
        }
        Err(LoadsBytesError::Codec(e)) => {
            return Err(undecidable(format!("{shown} is not valid JSON: {e}")))
        }
        Err(LoadsBytesError::Loads(e @ (LoadsError::Decode(_) | LoadsError::Value(_)))) => {
            return Err(undecidable(format!(
                "{shown} is not valid JSON: {}",
                e.message()
            )))
        }
        Err(LoadsBytesError::Loads(e)) => {
            return Err(WorkflowError::builtin(e.class_name(), e.message()))
        }
    };
    let Value::Object(top) = data else {
        return Err(undecidable(format!(
            "{shown}'s top level is not a JSON object"
        )));
    };
    match top.get("work_items") {
        None => Ok(Some(Map::new())),
        Some(Value::Object(items)) => Ok(Some(items.clone())),
        Some(_) => Err(undecidable(format!(
            "{shown}'s work_items is not a JSON object"
        ))),
    }
}

/// `resolve_feedback_layout(repo_root, work_item_id)`: `scoped`, `legacy-scoped` or `legacy-flat`.
pub fn resolve_feedback_layout(repo_root: &Path, work_item_id: &str) -> Fallible<&'static str> {
    valid_id(work_item_id)?;
    let work_items = load_feedback_layout_work_items(repo_root)?;
    let entry = work_items
        .as_ref()
        .and_then(|w| w.get(work_item_id))
        .filter(|e| !e.is_null());
    if let Some(entry) = entry {
        let Value::Object(fields) = entry else {
            return Err(undecidable(format!(
                "work_items[{}] is not a JSON object",
                py_repr_str(work_item_id)
            )));
        };
        if let Some(layout) = fields.get("feedback_layout") {
            return match layout.as_str() {
                Some(s) if c::FEEDBACK_LAYOUT_VALUES.contains(&s) => Ok(c::FEEDBACK_LAYOUT_SCOPED),
                _ => Err(err(
                    "UnknownFeedbackLayoutError",
                    format!(
                        "work_items[{}].feedback_layout == {} -- expected one of ['scoped'] or absent",
                        py_repr_str(work_item_id),
                        py_repr_value(layout)
                    ),
                )),
            };
        }
    }
    if py_is_dir(&py_join(
        repo_root,
        &rel(&[".ai-review", work_item_id, "feedback"]),
    )) {
        return Ok(c::FEEDBACK_LAYOUT_LEGACY_SCOPED);
    }
    Ok(c::FEEDBACK_LAYOUT_LEGACY_FLAT)
}

/// `resolve_feedback_dir(repo_root, work_item_id)`, repo-root-relative.
pub fn resolve_feedback_dir(repo_root: &Path, work_item_id: &str) -> Fallible<PathBuf> {
    if resolve_feedback_layout(repo_root, work_item_id)? == c::FEEDBACK_LAYOUT_LEGACY_FLAT {
        return Ok(PathBuf::from(c::FLAT_FEEDBACK_DIR));
    }
    Ok(rel(&[".ai-review", work_item_id, "feedback"]))
}

/// `ensure_feedback_dir(repo_root, work_item_id)`: creates the resolved directory and its parents.
pub fn ensure_feedback_dir(repo_root: &Path, work_item_id: &str) -> Fallible<PathBuf> {
    let feedback_dir = resolve_feedback_dir(repo_root, work_item_id)?;
    mkdir_parents_exist_ok(&py_join(repo_root, &feedback_dir))?;
    Ok(feedback_dir)
}

/// `resolve_feedback_path_contract(repo_root, work_item_id)`.
pub fn resolve_feedback_path_contract(repo_root: &Path, work_item_id: &str) -> Fallible<Value> {
    let layout = resolve_feedback_layout(repo_root, work_item_id)?;
    let feedback_dir = resolve_feedback_dir(repo_root, work_item_id)?;
    let at = |name: &str| path_text(&py_join(&feedback_dir, Path::new(name)));
    let mut out = Map::new();
    out.insert("work_item_id".into(), work_item_id.into());
    out.insert("layout".into(), layout.into());
    out.insert("feedback_dir".into(), path_text(&feedback_dir).into());
    out.insert(
        "review_feedback_path".into(),
        at("REVIEW_FEEDBACK.md").into(),
    );
    out.insert(
        "functional_review_path".into(),
        at("FUNCTIONAL_REVIEW.md").into(),
    );
    Ok(Value::Object(out))
}

/// `resolve_functional_review_consumed_marker_path(repo_root, work_item_id)`.
pub fn resolve_functional_review_consumed_marker_path(
    repo_root: &Path,
    work_item_id: &str,
) -> Fallible<PathBuf> {
    Ok(py_join(
        &resolve_feedback_dir(repo_root, work_item_id)?,
        Path::new("FUNCTIONAL_REVIEW.consumed"),
    ))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A snapshot: the relative POSIX path as the code points of Python's surrogate-escaped
/// `str` (so ordering and `repr` are Python's), with the sha256.
pub type Snapshot = BTreeMap<Vec<u32>, String>;

/// `repr` of a snapshot key.
fn key_repr(key: &[u32]) -> String {
    crate::state_reader::py_repr_path(&units_path(key))
}

/// `_snapshot_directory_file_hashes(directory)`: every regular file under `directory`
/// (symlinks to regular files included), keyed by its relative POSIX path, with its sha256.
pub fn snapshot_directory_file_hashes(directory: &Path) -> Fallible<Snapshot> {
    let mut entries = py_rglob_star(directory);
    entries.sort_by_key(|p| py_path_sort_key(p));
    let mut out = BTreeMap::new();
    for entry in entries {
        let full = py_join(directory, &entry);
        if py_is_file(&full) {
            let bytes = read_bytes(&full).map_err(|f| f.exception(&full))?;
            out.insert(
                str_units(entry.as_os_str().as_encoded_bytes()),
                sha256_hex(&bytes),
            );
        }
    }
    Ok(out)
}

fn list_of_reprs(reprs: &[String]) -> String {
    format!("[{}]", reprs.join(", "))
}

/// `verify_relocation_file_set_complete(source_snapshot, dest_dir)`.
pub fn verify_relocation_file_set_complete(
    source_snapshot: &Snapshot,
    dest_dir: &Path,
) -> Fallible<()> {
    let dest_snapshot = if py_is_dir(dest_dir) {
        snapshot_directory_file_hashes(dest_dir)?
    } else {
        Snapshot::new()
    };
    let missing: Vec<String> = source_snapshot
        .keys()
        .filter(|k| !dest_snapshot.contains_key(*k))
        .map(|k| key_repr(k))
        .collect();
    let mismatched: Vec<String> = source_snapshot
        .iter()
        .filter(|(k, v)| dest_snapshot.get(*k).is_some_and(|d| d != *v))
        .map(|(k, _)| key_repr(k))
        .collect();
    if missing.is_empty() && mismatched.is_empty() {
        return Ok(());
    }
    Err(err(
        "BundleRelocationPartialMoveError",
        format!(
            "post-move verification failed for {}: missing={}, content_mismatched={}",
            path_text(dest_dir),
            list_of_reprs(&missing),
            list_of_reprs(&mismatched)
        ),
    ))
}

/// `relocate_flat_bundle_to_scoped_layout(repo_root, work_item_id)`.
pub fn relocate_flat_bundle_to_scoped_layout(repo_root: &Path, work_item_id: &str) -> Fallible<()> {
    valid_id(work_item_id)?;
    let flat_dir = py_join(repo_root, &rel(&[".ai-review", "current"]));
    let flat_archive = py_join(repo_root, &rel(&[".ai-review", "review-bundle.tar.gz"]));
    let dest_root = py_join(repo_root, &rel(&[".ai-review", work_item_id]));
    let dest_dir = py_join(&dest_root, Path::new("current"));
    let dest_archive = py_join(&dest_root, Path::new("review-bundle.tar.gz"));

    if py_is_dir(&dest_dir) && !scandir_names(&dest_dir)?.is_empty() {
        return Err(err(
            "BundleRelocationDestinationExistsError",
            format!(
                "destination {} already exists and is non-empty; refusing to relocate {} into it",
                path_text(&dest_dir),
                path_text(&flat_dir)
            ),
        ));
    }
    if !py_is_dir(&flat_dir) {
        return Err(err(
            "MissingRequiredBundleFileError",
            py_repr_list(&[path_text(&flat_dir)]),
        ));
    }
    let source_snapshot = snapshot_directory_file_hashes(&flat_dir)?;

    mkdir_parents_exist_ok(&dest_root)?;
    shutil::move_path(&flat_dir, &dest_dir)?;
    if py_is_file(&flat_archive) {
        shutil::move_path(&flat_archive, &dest_archive)?;
    }
    verify_relocation_file_set_complete(&source_snapshot, &dest_dir)
}

/// `resolve_rejected_marker_path(repo_root, work_item_id)`: the parent of the bundle
/// directory, `/ "REJECTED"`.
pub fn resolve_rejected_marker_path(repo_root: &Path, work_item_id: &str) -> Fallible<PathBuf> {
    let bundle_dir = resolve_bundle_dir(repo_root, work_item_id, None)?;
    Ok(py_join(&py_parent(&bundle_dir), Path::new("REJECTED")))
}

/// `assert_bundle_not_rejected(repo_root, work_item_id)`: a present marker refuses, and so does
/// one whose presence cannot be determined.
pub fn assert_bundle_not_rejected(repo_root: &Path, work_item_id: &str) -> Fallible<()> {
    let marker_path = resolve_rejected_marker_path(repo_root, work_item_id)?;
    let full_path = py_join(repo_root, &marker_path);
    match fs::metadata(&full_path) {
        Ok(_) => {}
        Err(e) if e.raw_os_error() == Some(2) => return Ok(()),
        Err(e) => {
            return Err(err(
                "BundleRejectedError",
                format!(
                    "{}'s presence could not be determined ({}); treated as present -- \
                     {work_item_id}'s current bundle is refused until a fresh, successful \
                     generation completes and clears it",
                    path_text(&marker_path),
                    oserror_repr(&e)
                ),
            ))
        }
    }
    let mut detail = match read_text(&full_path) {
        Ok(text) => py_strip(&text).to_owned(),
        Err(ReadTextFail::Os(f)) => format!("<unreadable: {}>", oserror_repr(&f.err)),
        Err(ReadTextFail::Decode(e)) => {
            return Err(WorkflowError::builtin("UnicodeDecodeError", e.to_string()))
        }
    };
    if detail.is_empty() {
        detail = "<empty marker>".to_owned();
    }
    Err(err(
        "BundleRejectedError",
        format!(
            "{work_item_id}'s current bundle is REJECTED ({}: {detail}) -- refusing before this \
             operation's first durable write, read, or report; a fresh, successful generation is \
             required before this work item's bundle is reviewable, ingestible, or approvable again",
            path_text(&marker_path)
        ),
    ))
}

/// `withdraw_bundle(repo_root, work_item_id, reason)`: marker first, then the archive and
/// `MANIFEST.md` removed, then `current/` renamed to a quarantine sibling; the marker goes
/// only when every step completed. `ids` is the `uuid.uuid4().hex` seam (D-005).
pub fn withdraw_bundle(
    repo_root: &Path,
    work_item_id: &str,
    reason: &str,
    ids: &dyn IdSource,
) -> Fallible<PathBuf> {
    let bundle_dir = py_join(
        repo_root,
        &resolve_bundle_dir(repo_root, work_item_id, None)?,
    );
    let root_dir = py_parent(&bundle_dir);
    let marker_path = py_join(
        repo_root,
        &resolve_rejected_marker_path(repo_root, work_item_id)?,
    );
    let archive_path = py_join(&root_dir, Path::new("review-bundle.tar.gz"));
    let manifest_path = py_join(&bundle_dir, Path::new(c::MANIFEST_FILENAME));
    let quarantine_path = py_join(
        &root_dir,
        Path::new(&format!("current.rejected-{}", ids.next_hex())),
    );

    let mark = |text: &str| write_text(&marker_path, text);
    let fail = |step: &str, exc: &std::io::Error, surviving: String| -> WorkflowError {
        let text = format!(
            "REJECTED: withdrawal FAILED at step {}\nreason: {reason}\nerror: {}\nsurviving: {surviving}\n",
            py_repr_str(step),
            oserror_repr(exc)
        );
        if let Err(e) = write_text(&marker_path, &text) {
            return e;
        }
        err(
            "BundleWithdrawalError",
            format!(
                "withdrawal failed at step {}: {}",
                py_repr_str(step),
                oserror_repr(exc)
            ),
        )
    };
    let progress =
        |step: &str| format!("REJECTED: withdrawal in progress\nreason: {reason}\nstep: {step}\n");

    mark(&progress("starting"))?;

    if py_exists(&archive_path) {
        if let Err(e) = fs::remove_file(&archive_path) {
            return Err(fail(
                "remove archive",
                &e,
                format!(
                    "{}, {}, {}",
                    path_text(&archive_path),
                    path_text(&manifest_path),
                    path_text(&bundle_dir)
                ),
            ));
        }
    }
    mark(&progress("archive removed"))?;

    if py_exists(&manifest_path) {
        if let Err(e) = fs::remove_file(&manifest_path) {
            return Err(fail(
                "remove MANIFEST.md",
                &e,
                format!("{}, {}", path_text(&manifest_path), path_text(&bundle_dir)),
            ));
        }
    }
    mark(&progress("MANIFEST.md removed"))?;

    if let Err(e) = fs::rename(&bundle_dir, &quarantine_path) {
        return Err(fail("quarantine current/", &e, path_text(&bundle_dir)));
    }

    fs::remove_file(&marker_path).map_err(|e| oserror(&e, Some(&marker_path), None))?;
    Ok(quarantine_path)
}

/// `clear_rejected_marker_if_present(repo_root, work_item_id)`.
pub fn clear_rejected_marker_if_present(repo_root: &Path, work_item_id: &str) -> Fallible<()> {
    let marker_path = py_join(
        repo_root,
        &resolve_rejected_marker_path(repo_root, work_item_id)?,
    );
    if py_exists(&marker_path) {
        fs::remove_file(&marker_path).map_err(|e| oserror(&e, Some(&marker_path), None))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::SequenceIds;

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wc-fpio-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn put(root: &Path, rel: &str, text: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    /// Git cannot commit a `.git` entry, so the case `fp-io-snapshot-dotfiles` has none; the
    /// listing (`rglob("*")` lists hidden entries and a `.git` directory like any other) is
    /// checked here with one made at run time.
    #[test]
    fn snapshot_lists_a_dot_git_entry_and_hidden_files() {
        let root = scratch("snapshot-dotgit");
        put(&root, "d/.git/x", "g");
        put(&root, "d/.hidden", "h");
        put(&root, "d/n", "n");
        let snapshot = snapshot_directory_file_hashes(&root.join("d")).unwrap();
        let names: Vec<String> = snapshot
            .keys()
            .map(|k| units_path(k).to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec![".git/x", ".hidden", "n"]);
        assert_eq!(
            snapshot[&str_units(b".git/x")],
            "cd0aa9856147b6c5b4ff2b7dfee5da20aa38253099ef1b4a64aced233c9afe29"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bundle_dir_follows_the_item_root_not_current() {
        let root = scratch("bundle");
        let flat = resolve_bundle_dir(&root, "wi", None).unwrap();
        assert_eq!(
            flat.as_os_str(),
            Path::new(".ai-review/current").as_os_str()
        );
        put(&root, ".ai-review/wi/current.rejected-1/x", "x");
        let scoped = resolve_bundle_dir(&root, "wi", None).unwrap();
        assert_eq!(
            scoped.as_os_str(),
            Path::new(".ai-review/wi/current").as_os_str()
        );
        assert_eq!(
            resolve_bundle_dir(&root, "other", Some("plan")).unwrap(),
            Path::new(".ai-review/other/current")
        );
        let e = resolve_bundle_dir(&root, "wi", Some("bogus")).unwrap_err();
        assert_eq!(e.class(), "InvalidBundleStageError");
        assert_eq!(
            e.message(),
            "unknown bundle stage 'bogus' -- expected one of ['functional-review', \
             'implementation', 'plan', 'post-fix'] or None"
        );
        assert_eq!(
            resolve_bundle_dir(&root, "Bad", None).unwrap_err().class(),
            "InvalidWorkItemIdError"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_feedback_layout_decision() {
        let root = scratch("layout");
        assert_eq!(resolve_feedback_layout(&root, "wi").unwrap(), "legacy-flat");
        put(&root, ".ai-review/wi/feedback/x", "x");
        assert_eq!(
            resolve_feedback_layout(&root, "wi").unwrap(),
            "legacy-scoped"
        );
        put(
            &root,
            "docs/ai-workflow/WORKFLOW_STATE.json",
            r#"{"work_items": {"wi": {"feedback_layout": "scoped"}, "bad": {"feedback_layout": 3}, "list": []}}"#,
        );
        assert_eq!(resolve_feedback_layout(&root, "wi").unwrap(), "scoped");
        let e = resolve_feedback_layout(&root, "bad").unwrap_err();
        assert_eq!(e.class(), "UnknownFeedbackLayoutError");
        assert_eq!(
            e.message(),
            "work_items['bad'].feedback_layout == 3 -- expected one of ['scoped'] or absent"
        );
        let e = resolve_feedback_layout(&root, "list").unwrap_err();
        assert_eq!(e.class(), "FeedbackLayoutUndecidableError");
        assert_eq!(e.message(), "work_items['list'] is not a JSON object");
        put(&root, "docs/ai-workflow/WORKFLOW_STATE.json", "{");
        let e = resolve_feedback_layout(&root, "wi").unwrap_err();
        assert!(e.message().ends_with(
            "WORKFLOW_STATE.json is not valid JSON: Expecting property name enclosed in double quotes: line 1 column 2 (char 1)"
        ), "{e}");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_withdrawal_leaves_a_quarantine_and_no_marker() {
        let root = scratch("withdraw");
        put(&root, ".ai-review/wi/current/MANIFEST.md", "m");
        put(&root, ".ai-review/wi/current/PLAN.md", "p");
        put(&root, ".ai-review/wi/review-bundle.tar.gz", "t");
        let q = withdraw_bundle(&root, "wi", "why", &SequenceIds::new()).unwrap();
        assert_eq!(
            q,
            root.join(".ai-review/wi/current.rejected-00000000000000000000000000000001")
        );
        assert!(q.join("PLAN.md").is_file());
        assert!(!q.join("MANIFEST.md").exists());
        assert!(!root.join(".ai-review/wi/review-bundle.tar.gz").exists());
        assert!(!root.join(".ai-review/wi/REJECTED").exists());
        // the item stays scoped through the withdrawal, so a leftover marker would still be found
        assert_eq!(
            resolve_rejected_marker_path(&root, "wi").unwrap(),
            Path::new(".ai-review/wi/REJECTED")
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_marker_refuses_with_its_own_text() {
        let root = scratch("marker");
        assert!(assert_bundle_not_rejected(&root, "wi").is_ok());
        put(&root, ".ai-review/REJECTED", " reason one\r\nstep: x \n");
        let e = assert_bundle_not_rejected(&root, "wi").unwrap_err();
        assert_eq!(e.class(), "BundleRejectedError");
        assert!(
            e.message().starts_with(
                "wi's current bundle is REJECTED (.ai-review/REJECTED: reason one\nstep: x) -- refusing"
            ),
            "{e}"
        );
        clear_rejected_marker_if_present(&root, "wi").unwrap();
        assert!(assert_bundle_not_rejected(&root, "wi").is_ok());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn the_pathspec_environment_loses_only_the_three_modes() {
        let pair = |k: &str, v: &str| (OsString::from(k), OsString::from(v));
        let env = vec![
            pair("PATH", "/bin"),
            pair("GIT_GLOB_PATHSPECS", "1"),
            pair("GIT_LITERAL_PATHSPECS", "1"),
            pair("GIT_NOGLOB_PATHSPECS", ""),
            pair("GIT_ICASE_PATHSPECS", "0"),
            pair("HOME", "/h"),
        ];
        let kept = without_conflicting_pathspec_modes(env.into_iter());
        assert_eq!(
            kept,
            vec![
                pair("PATH", "/bin"),
                pair("GIT_LITERAL_PATHSPECS", "1"),
                pair("HOME", "/h")
            ]
        );
    }
}

#[cfg(test)]
mod non_utf8_tests {
    use super::*;
    use std::os::unix::ffi::OsStrExt;

    /// Python: files `\xff` and `a` missing from an existing empty destination gives
    /// `missing=['a', '\udcff']` (code-point order, the lone surrogate escaped by repr).
    #[test]
    fn a_non_utf8_name_sorts_and_prints_like_a_surrogate_escaped_str() {
        let root = std::env::temp_dir().join(format!("wc-fpio-nonutf8-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join(".ai-review/current")).unwrap();
        fs::create_dir_all(root.join(".ai-review/wi/current")).unwrap();
        fs::write(root.join(".ai-review/current/a"), "1").unwrap();
        fs::write(
            root.join(".ai-review/current")
                .join(std::ffi::OsStr::from_bytes(b"\xff")),
            "2",
        )
        .unwrap();
        let e = relocate_flat_bundle_to_scoped_layout(&root, "wi").unwrap_err();
        assert_eq!(e.class(), "BundleRelocationPartialMoveError");
        assert!(
            e.message()
                .ends_with("missing=['a', '\\udcff'], content_mismatched=[]"),
            "{e}"
        );
        let _ = fs::remove_dir_all(&root);
    }
}
