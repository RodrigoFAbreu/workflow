//! The manifest readers and bundle checks of `workflow_fingerprint.py` that read files and
//! reach no git (port step 2b-iii, D-004): `MANIFEST.md`'s header fields and protected paths,
//! the stage-document revision checks, the bundle identifier of a directory and of an archive,
//! and the `REVIEW_REQUEST.md` statement of the review content id. The pure layer is
//! [`crate::fingerprint`]; the bundle and feedback layout IO is [`crate::fingerprint_io`].
//!
//! Every function names the Python function it ports (`scripts/workflow_fingerprint.py` of
//! Workflow 2.29.17 on CPython 3.14). The crate has no regex engine (D-008), so each pattern is a
//! hand-written line matcher: `re.MULTILINE`'s `^` and `$` are the ends of a line split at `\n`
//! only (the text came from `read_text()`, so every other line break was already translated to
//! `\n`), `\S` and `\d` are the Unicode classes of `str` patterns ([`crate::pyfmt::is_space`],
//! [`crate::pyfmt::is_decimal`]). `int()` of such digits is [`crate::pyfmt::int_of_digits`]. See
//! `docs/FINGERPRINT_IO.md`.

use std::path::Path;

use serde_json::{Map, Value};

use crate::errors::WorkflowError;
use crate::fingerprint::{
    bundle_entry, finish_bundle_id, owner_executable, BundleEntries, BundleKey, Fallible,
};
use crate::fingerprint_constants as c;
use crate::pyfmt::os::{
    path_text, py_is_dir, py_is_file, py_is_symlink, py_join, py_normalize, py_path_sort_key,
    py_rglob_star, read_bytes, read_text, ReadTextFail,
};
use crate::pyfmt::{
    int_of_digits, is_decimal, is_space, py_repr_list, py_repr_str, py_repr_value, py_str_value,
    py_strip, splitlines, tarfile,
};
use crate::temp::TempRoot;

fn err(class: &str, message: impl Into<String>) -> WorkflowError {
    WorkflowError::new(class, message)
}

/// `Path.read_text()` with its failures as the exceptions Python raises.
fn read_str(path: &Path) -> Fallible<String> {
    read_text(path).map_err(|f| match f {
        ReadTextFail::Os(f) => f.exception(path),
        ReadTextFail::Decode(e) => WorkflowError::builtin("UnicodeDecodeError", e.to_string()),
    })
}

/// `path.read_text() if path.is_file() else ""`.
fn read_or_empty(path: &Path) -> Fallible<String> {
    if py_is_file(path) {
        read_str(path)
    } else {
        Ok(String::new())
    }
}

/// `bundle_dir / name`, as the text `str(path)` shows.
fn child(dir: &Path, name: &str) -> (std::path::PathBuf, String) {
    let p = py_join(dir, Path::new(name));
    let shown = path_text(&p);
    (p, shown)
}

// ---- the line patterns ---------------------------------------------------------------------

/// The lines of a text in the `re.MULTILINE` sense.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
}

pub(crate) fn is_hex_lower(s: &str, n: usize) -> bool {
    s.len() == n
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// `^<label>: (.+)$`, the first line.
fn rest_of_line<'t>(text: &'t str, label: &str) -> Option<&'t str> {
    lines(text).find_map(|l| l.strip_prefix(label).filter(|r| !r.is_empty()))
}

/// `^<label>: ([0-9a-f]{n})$`, the first line.
fn hex_field<'t>(text: &'t str, label: &str, n: usize) -> Option<&'t str> {
    lines(text).find_map(|l| l.strip_prefix(label).filter(|r| is_hex_lower(r, n)))
}

/// `^<label>: (\S+)$`, the first line.
fn word_field<'t>(text: &'t str, label: &str) -> Option<&'t str> {
    lines(text).find_map(|l| {
        l.strip_prefix(label)
            .filter(|r| !r.is_empty() && !r.chars().any(is_space))
    })
}

/// The Unicode digits of a `\d+` capture, as the text of `int(...)` or its `ValueError`.
fn int_text(digits: &str) -> Fallible<String> {
    int_of_digits(digits).map_err(|m| WorkflowError::builtin("ValueError", m))
}

/// `int(group) != value` for a decoded JSON value: only an `int` (or `bool`) can be equal.
fn differs_from(canonical: &str, value: &Value) -> bool {
    match crate::pyfmt::py_int(value) {
        Some((neg, digits)) => neg || digits != canonical,
        None => true,
    }
}

// ---- generation metadata -------------------------------------------------------------------

/// `read_manifest_generation_metadata(manifest_path)`: the `worktree_root` and `generation_head`
/// the manifest states, in that order, `{}` for an absent file.
pub fn read_manifest_generation_metadata(
    manifest_path: &Path,
) -> Fallible<Vec<(&'static str, String)>> {
    if !py_is_file(manifest_path) {
        return Ok(Vec::new());
    }
    let content = read_str(manifest_path)?;
    let mut fields = Vec::new();
    if let Some(root) = rest_of_line(&content, "worktree_root: ") {
        fields.push(("worktree_root", root.to_owned()));
    }
    if let Some(head) = hex_field(&content, "generation_head: ", 40) {
        fields.push(("generation_head", head.to_owned()));
    }
    Ok(fields)
}

// ---- stage documents -----------------------------------------------------------------------

/// `PLAN_TITLE_REVISION_RE.search(content)`: the digits of the first `(Revision N)`.
pub(crate) fn plan_title_revision(content: &str) -> Option<&str> {
    const OPEN: &str = "(Revision ";
    content.match_indices(OPEN).find_map(|(i, _)| {
        let rest = &content[i + OPEN.len()..];
        let end = rest.find(|c: char| !is_decimal(c)).unwrap_or(rest.len());
        (end > 0 && rest[end..].starts_with(')')).then(|| &rest[..end])
    })
}

/// `assert_stage_completeness(bundle_dir, stage, *, plan_revision=None, implementation_revision=None)`.
/// `stage` and the revisions are the values the caller passed, any JSON type.
pub fn assert_stage_completeness(
    bundle_dir: &Path,
    stage: &Value,
    plan_revision: Option<&Value>,
    implementation_revision: Option<&Value>,
) -> Fallible<()> {
    let is_stage = |name: &str| matches!(stage, Value::String(s) if s == name);
    if is_stage("plan") {
        let Some(plan_revision) = plan_revision.filter(|v| !v.is_null()) else {
            return Err(err(
                "StageCompletenessError",
                "plan_revision is required for the plan stage",
            ));
        };
        let (plan_path, shown) = child(bundle_dir, "PLAN.md");
        let content = read_or_empty(&plan_path)?;
        let Some(group) = plan_title_revision(&content) else {
            return Err(err(
                "StageCompletenessError",
                format!(
                    "{shown} states no '(Revision N)' marker -- expected Revision {}",
                    py_str_value(plan_revision)
                ),
            ));
        };
        if differs_from(&int_text(group)?, plan_revision) {
            return Err(err(
                "StageCompletenessError",
                format!(
                    "{shown} states Revision {group}, the authoritative plan document \
                     currently declares Revision {}",
                    py_str_value(plan_revision)
                ),
            ));
        }
        Ok(())
    } else if is_stage("implementation") || is_stage("post-fix") {
        let Some(revision) = implementation_revision.filter(|v| !v.is_null()) else {
            return Err(err(
                "StageCompletenessError",
                "implementation_revision is required for the implementation/post-fix stage",
            ));
        };
        let (summary_path, shown) = child(bundle_dir, "IMPLEMENTATION_SUMMARY.md");
        let content = read_or_empty(&summary_path)?;
        let group = lines(&content).find_map(|l| {
            l.strip_prefix("implementation_revision: ")
                .filter(|r| !r.is_empty() && r.chars().all(is_decimal))
        });
        let Some(group) = group else {
            return Err(err(
                "StageCompletenessError",
                format!(
                    "{shown} states no 'implementation_revision: N' line -- expected {}",
                    py_str_value(revision)
                ),
            ));
        };
        if differs_from(&int_text(group)?, revision) {
            return Err(err(
                "StageCompletenessError",
                format!(
                    "{shown} states implementation_revision: {group}, the work item's \
                     current counter is {}",
                    py_str_value(revision)
                ),
            ));
        }
        Ok(())
    } else if is_stage("functional-review") {
        Ok(())
    } else {
        Err(err(
            "StageCompletenessError",
            format!("unknown stage: {}", py_repr_value(stage)),
        ))
    }
}

/// `assert_test_results_consistent_with_plan_review_request(bundle_dir, plan_revision, generation_head)`.
pub fn assert_test_results_consistent_with_plan_review_request(
    bundle_dir: &Path,
    plan_revision: &Value,
    generation_head: &Value,
) -> Fallible<()> {
    let (path, shown) = child(bundle_dir, "TEST_RESULTS.md");
    let content = read_or_empty(&path)?;
    let stale = |m: String| err("TestResultsStaleError", m);
    let revision = py_str_value(plan_revision);
    let expected_head = py_str_value(generation_head);
    let stage = lines(&content).find_map(|l| {
        let digits = l
            .strip_prefix("stage: plan (revision ")?
            .strip_suffix(')')?;
        (!digits.is_empty() && digits.chars().all(is_decimal)).then_some(digits)
    });
    let Some(group) = stage else {
        return Err(stale(format!(
            "{shown} states no 'stage: plan (revision N)' line -- expected revision {revision}. \
             A missing/empty file, or content describing a different stage (e.g. carried-forward \
             implementation-stage evidence), is exactly what this check exists to catch (item 272)"
        )));
    };
    if differs_from(&int_text(group)?, plan_revision) {
        return Err(stale(format!(
            "{shown} states 'stage: plan (revision {group})', the authoritative plan document \
             currently declares revision {revision}"
        )));
    }
    let Some(head) = hex_field(&content, "head: ", 40) else {
        return Err(stale(format!(
            "{shown} states no 'head: <sha>' line -- expected {expected_head}"
        )));
    };
    if !matches!(generation_head, Value::String(s) if s == head) {
        return Err(stale(format!(
            "{shown} states 'head: {head}', this generation's own HEAD is {expected_head}"
        )));
    }
    Ok(())
}

// ---- the bundle identifier -----------------------------------------------------------------

/// `compute_bundle_id(bundle_dir, *, manifest_content_override=None)`: the digest and the
/// `{rel: {"mode", "sha256"}}` entries of every regular file below `bundle_dir`. The walk is
/// `sorted(bundle_dir.rglob("*"))` (ordered by path parts), and each file is read, normalised and
/// checked before the next is looked at, so the first failing file decides the error. An entry is
/// keyed by the code points of Python's surrogate-escaped `rel` ([`BundleKey`]), so a name that
/// is not UTF-8 hashes as Python hashes it; `rel` in an `UnsupportedPathTypeError` message is
/// the `str()` text, a byte that is not UTF-8 shown as `\udcXX` (`DIV-NONUTF8-PATH-STR`).
pub fn compute_bundle_id(
    bundle_dir: &Path,
    manifest_content_override: Option<&[u8]>,
) -> Fallible<(String, BundleEntries)> {
    use std::os::unix::ffi::OsStrExt;
    let mut walked = py_rglob_star(bundle_dir);
    walked.sort_by_key(|p| py_path_sort_key(p));
    let mut entries = BundleEntries::new();
    for relative in walked {
        let full = py_join(bundle_dir, &relative);
        let rel = path_text(&relative);
        let key = BundleKey::from_os_bytes(py_normalize(&relative).as_os_str().as_bytes());
        if py_is_symlink(&full) {
            return Err(err("UnsupportedPathTypeError", rel));
        }
        if py_is_dir(&full) {
            continue;
        }
        if !py_is_file(&full) {
            return Err(err("UnsupportedPathTypeError", rel));
        }
        let mode = {
            use std::os::unix::fs::MetadataExt;
            let meta = std::fs::metadata(&full)
                .map_err(|e| crate::pyfmt::os::oserror(&e, Some(&full), None))?;
            owner_executable(i64::from(meta.mode()))
        };
        let content = match (key.as_text().as_deref(), manifest_content_override) {
            (Some(c::MANIFEST_FILENAME), Some(over)) => over.to_vec(),
            _ => read_bytes(&full).map_err(|f| f.exception(&full))?,
        };
        let entry = bundle_entry(&key, mode, content)?;
        entries.insert(key, entry);
    }
    finish_bundle_id(entries, manifest_content_override)
}

// ---- MANIFEST.md header fields -------------------------------------------------------------

/// `_read_manifest_binding_fields(manifest_path)`: the `work_item_id` and `base_commit` header
/// lines, `None` for a field with no such line and for an absent file.
pub fn read_manifest_binding_fields(
    manifest_path: &Path,
) -> Fallible<(Option<String>, Option<String>)> {
    if !py_is_file(manifest_path) {
        return Ok((None, None));
    }
    let content = read_str(manifest_path)?;
    Ok((
        word_field(&content, "work_item_id: ").map(str::to_owned),
        hex_field(&content, "base_commit: ", 40).map(str::to_owned),
    ))
}

/// `_assert_manifest_binding_agrees(manifest_path, *, work_item_id, base_commit)`: an existing
/// manifest must declare the resolved work item and, when it declares one, the base commit.
pub fn assert_manifest_binding_agrees(
    manifest_path: &Path,
    work_item_id: &Value,
    base_commit: &Value,
) -> Fallible<()> {
    if !py_is_file(manifest_path) {
        return Ok(());
    }
    let shown = path_text(manifest_path);
    let (recorded_id, recorded_base) = read_manifest_binding_fields(manifest_path)?;
    let mismatch = |m: String| err("BundleWorkItemMismatchError", m);
    let same =
        |recorded: &str, expected: &Value| matches!(expected, Value::String(s) if s == recorded);
    let Some(recorded_id) = recorded_id else {
        return Err(mismatch(format!(
            "{shown} exists but declares no work_item_id (unbound); expected {}",
            py_repr_value(work_item_id)
        )));
    };
    if !same(&recorded_id, work_item_id) {
        return Err(mismatch(format!(
            "{shown} is bound to work_item_id {}, expected {}",
            py_repr_str(&recorded_id),
            py_repr_value(work_item_id)
        )));
    }
    if let Some(recorded_base) = recorded_base {
        if !same(&recorded_base, base_commit) {
            return Err(mismatch(format!(
                "{shown} is bound to base_commit {}, expected {} for work item {}",
                py_repr_str(&recorded_base),
                py_repr_value(base_commit),
                py_repr_value(work_item_id)
            )));
        }
    }
    Ok(())
}

/// `read_manifest_identifiers(manifest_path)`: the `bundle_id` and `review_content_id` the
/// manifest states, a later line replacing an earlier one in the earlier one's place.
pub fn read_manifest_identifiers(manifest_path: &Path) -> Fallible<Vec<(String, String)>> {
    if !py_is_file(manifest_path) {
        return Ok(Vec::new());
    }
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in splitlines(&read_str(manifest_path)?, false) {
        let found = ["bundle_id", "review_content_id"].iter().find_map(|name| {
            let hex = line.strip_prefix(name)?.strip_prefix(": ")?;
            is_hex_lower(hex, 64).then(|| ((*name).to_owned(), hex.to_owned()))
        });
        if let Some((name, hex)) = found {
            match fields.iter_mut().find(|(k, _)| *k == name) {
                Some(slot) => slot.1 = hex,
                None => fields.push((name, hex)),
            }
        }
    }
    Ok(fields)
}

/// `read_plan_stage_manifest_fields(manifest_path)`: `stage`, `work_item_id`, `plan_revision` (an
/// `int`), `bundle_id` and `review_content_id`, `None` (`null`) for a field with no header line.
pub fn read_plan_stage_manifest_fields(manifest_path: &Path) -> Fallible<Value> {
    let mut fields = Map::new();
    for key in [
        "stage",
        "work_item_id",
        "plan_revision",
        "bundle_id",
        "review_content_id",
    ] {
        fields.insert(key.to_owned(), Value::Null);
    }
    if !py_is_file(manifest_path) {
        return Ok(Value::Object(fields));
    }
    let content = read_str(manifest_path)?;
    let stage = word_field(&content, "stage: ").map(str::to_owned);
    let revision = lines(&content).find_map(|l| {
        l.strip_prefix("plan_revision: ")
            .filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
    });
    let to_value = |s: Option<String>| s.map_or(Value::Null, Value::String);
    fields.insert("stage".to_owned(), to_value(stage));
    let (work_item_id, _) = read_manifest_binding_fields(manifest_path)?;
    fields.insert("work_item_id".to_owned(), to_value(work_item_id));
    if let Some(digits) = revision {
        let canonical = int_text(digits)?;
        fields.insert(
            "plan_revision".to_owned(),
            serde_json::from_str(&canonical).expect("canonical digits are a JSON number"),
        );
    }
    for (key, value) in read_manifest_identifiers(manifest_path)? {
        fields.insert(key, Value::String(value));
    }
    Ok(Value::Object(fields))
}

/// `read_plan_stage_manifest_base_commit(manifest_path)`.
pub fn read_plan_stage_manifest_base_commit(manifest_path: &Path) -> Fallible<Option<String>> {
    Ok(read_manifest_binding_fields(manifest_path)?.1)
}

/// `read_plan_stage_manifest_protected_paths(manifest_path)`: the entries of the `## Protected
/// paths` section, `None` when the file or the section is absent. Python returns a `frozenset`
/// of `str`, whose order follows the hash seed: the entries are listed in document order, each
/// once (`DIV-HASH-SEED-ORDER`).
pub fn read_plan_stage_manifest_protected_paths(
    manifest_path: &Path,
) -> Fallible<Option<Vec<String>>> {
    if !py_is_file(manifest_path) {
        return Ok(None);
    }
    let content = read_str(manifest_path)?;
    let mut section: Option<Vec<String>> = None;
    for line in splitlines(&content, false) {
        if line.starts_with("## ") {
            if section.is_some() {
                break;
            }
            if py_strip(line) == "## Protected paths" {
                section = Some(Vec::new());
            }
            continue;
        }
        if let (Some(paths), Some(entry)) = (section.as_mut(), line.strip_prefix("- ")) {
            let entry = py_strip(entry).to_owned();
            if !paths.contains(&entry) {
                paths.push(entry);
            }
        }
    }
    Ok(section)
}

/// `compute_archived_bundle_id(archive_path)`: [`compute_bundle_id`] over the `current/` member of
/// a bundle archive extracted (`tarfile.open`, `extractall(filter="data")`) into a private
/// temporary directory, removed afterwards on every path.
pub fn compute_archived_bundle_id(archive_path: &Path, temp: &dyn TempRoot) -> Fallible<String> {
    let tmp = temp
        .make_dir("tmp")
        .map_err(|e| crate::pyfmt::os::oserror(&e, None, None))?;
    let result = tarfile::extract_data(archive_path, &tmp)
        .and_then(|()| compute_bundle_id(&py_join(&tmp, Path::new("current")), None));
    crate::pyfmt::os::rmtree_ignore_errors(&tmp);
    result.map(|(id, _)| id)
}

/// `assert_review_request_states_review_content_id(bundle_dir, review_content_id)`:
/// `REVIEW_REQUEST.md` must state the same `review_content_id` as the manifest computes.
pub fn assert_review_request_states_review_content_id(
    bundle_dir: &Path,
    review_content_id: &Value,
) -> Fallible<()> {
    let (path, shown) = child(bundle_dir, "REVIEW_REQUEST.md");
    let content = read_or_empty(&path)?;
    let matches: Vec<&str> = lines(&content)
        .filter_map(|l| {
            l.strip_prefix("review_content_id: ")
                .filter(|h| is_hex_lower(h, 64))
        })
        .collect();
    let Some(&stated) = matches.first() else {
        return Err(err("MissingReviewContentIdStatementError", shown));
    };
    let mut distinct: Vec<String> = matches.iter().map(|m| (*m).to_owned()).collect();
    distinct.sort();
    distinct.dedup();
    if distinct.len() > 1 {
        return Err(err(
            "ReviewContentIdMismatchError",
            format!(
                "{shown} states disagreeing review_content_id values: {}",
                py_repr_list(&distinct)
            ),
        ));
    }
    if !matches!(review_content_id, Value::String(s) if s == stated) {
        return Err(err(
            "ReviewContentIdMismatchError",
            format!(
                "{shown} states review_content_id={}, manifest computes {}",
                py_repr_str(stated),
                py_repr_value(review_content_id)
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn scratch(tag: &str) -> crate::testdir::TestDir {
        crate::testdir::TestDir::new(&format!("fpman-{tag}"))
    }

    fn put(root: &Path, rel: &str, text: &str) -> PathBuf {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, text).unwrap();
        p
    }

    const H40: &str = "0123456789abcdef0123456789abcdef01234567";
    const H64: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn title_revision_is_the_first_marker() {
        assert_eq!(plan_title_revision("# Plan (Revision 7)\n"), Some("7"));
        assert_eq!(
            plan_title_revision("(Revision x) (Revision 12)"),
            Some("12")
        );
        assert_eq!(plan_title_revision("(Revision 7 )"), None);
        assert_eq!(plan_title_revision("(Revision )"), None);
        assert_eq!(plan_title_revision("(Revision \u{663})"), Some("\u{663}"));
    }

    #[test]
    fn protected_paths_are_listed_in_document_order_once() {
        let d = scratch("prot");
        let m = put(
            &d,
            "M.md",
            "x\n## Protected paths\n- b\n- a\n-  b  \n- \n## Excluded\n- c\n",
        );
        assert_eq!(
            read_plan_stage_manifest_protected_paths(&m).unwrap(),
            Some(vec!["b".into(), "a".into(), "".into()])
        );
        assert_eq!(
            read_plan_stage_manifest_protected_paths(&d.join("none")).unwrap(),
            None
        );
        let no = put(&d, "N.md", "## Other\n- a\n");
        assert_eq!(read_plan_stage_manifest_protected_paths(&no).unwrap(), None);
    }

    #[test]
    fn generation_metadata_reads_the_first_matching_line() {
        let d = scratch("gen");
        let m = put(
            &d,
            "M.md",
            &format!("worktree_root: /a b\nworktree_root: /c\ngeneration_head: {H40}\n"),
        );
        assert_eq!(
            read_manifest_generation_metadata(&m).unwrap(),
            vec![
                ("worktree_root", "/a b".to_owned()),
                ("generation_head", H40.to_owned())
            ]
        );
        let bad = put(&d, "B.md", "worktree_root: \ngeneration_head: abc\n");
        assert!(read_manifest_generation_metadata(&bad).unwrap().is_empty());
    }

    #[test]
    fn identifiers_take_a_later_line_in_the_earlier_place() {
        let d = scratch("ids");
        let m = put(
            &d,
            "M.md",
            &format!(
                "bundle_id: {H64}\nreview_content_id: {H64}\nbundle_id: {}\n",
                "f".repeat(64)
            ),
        );
        let got = read_manifest_identifiers(&m).unwrap();
        assert_eq!(got[0], ("bundle_id".to_owned(), "f".repeat(64)));
        assert_eq!(got[1].0, "review_content_id");
    }

    #[test]
    fn stage_completeness_messages() {
        let d = scratch("stage");
        put(&d, "PLAN.md", "# P (Revision 3)\n");
        let plan = Value::String("plan".into());
        assert!(assert_stage_completeness(&d, &plan, Some(&serde_json::json!(3)), None).is_ok());
        let e =
            assert_stage_completeness(&d, &plan, Some(&serde_json::json!(4)), None).unwrap_err();
        assert!(e.message().ends_with(
            "states Revision 3, the authoritative plan document currently declares Revision 4"
        ));
        let e = assert_stage_completeness(&d, &plan, None, None).unwrap_err();
        assert_eq!(e.message(), "plan_revision is required for the plan stage");
        let e = assert_stage_completeness(&d, &Value::Bool(true), None, None).unwrap_err();
        assert_eq!(e.message(), "unknown stage: True");
    }

    #[test]
    fn bundle_id_walks_sorted_by_parts_and_stops_at_the_first_bad_file() {
        let d = scratch("walk");
        put(&d, "MANIFEST.md", "m\n");
        put(&d, "a/z", "z");
        put(&d, "a.b", "b");
        put(&d, "CHANGED_FILES.txt", "no generated line\n");
        let e = compute_bundle_id(&d, None).unwrap_err();
        assert_eq!(e.class(), "MissingGeneratedTimestampError");
        fs::remove_file(d.join("CHANGED_FILES.txt")).unwrap();
        let (digest, entries) = compute_bundle_id(&d, None).unwrap();
        assert_eq!(digest.len(), 64);
        assert_eq!(entries.len(), 3);
        let (with_override, _) = compute_bundle_id(&d, Some(b"other\n")).unwrap();
        assert_ne!(with_override, digest);
    }

    /// Writes a file whose name is given as raw bytes (not necessarily UTF-8).
    fn put_raw(root: &Path, rel: &[u8], content: &[u8]) {
        use std::os::unix::ffi::OsStrExt;
        let p = root.join(std::ffi::OsStr::from_bytes(rel));
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(&p, content).unwrap();
    }

    fn keys(entries: &BundleEntries) -> Vec<Vec<u32>> {
        entries.keys().map(|k| k.code_points().to_vec()).collect()
    }

    fn units(s: &str) -> Vec<u32> {
        s.chars().map(u32::from).collect()
    }

    // The digests below were computed by Python's `compute_bundle_id` over the same trees.
    #[test]
    fn bundle_id_keys_a_name_that_is_not_utf8_by_its_surrogate_escape() {
        let d = scratch("nonutf8");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"\xff", b"raw\n");
        put_raw(&d, b"\\udcff", b"literal\n");
        let (digest, entries) = compute_bundle_id(&d, None).unwrap();
        assert_eq!(
            digest,
            "096b799c96a9528c40d78b13889da9b17651caa14984272d8bb0d179b4e78792"
        );
        assert_eq!(
            keys(&entries),
            [units("MANIFEST.md"), units("\\udcff"), vec![0xdcff]]
        );
        assert_eq!(entries.keys().nth(2).unwrap().as_text(), None);
        put_raw(&d, b"\\udcff", b"literal, changed\n");
        let (changed, _) = compute_bundle_id(&d, None).unwrap();
        assert_eq!(
            changed,
            "35fa678d1bdb6f8a631a7b9192e5ab296d820caa160e55777ea7b8d569f64795"
        );
    }

    #[test]
    fn bundle_id_orders_keys_by_code_point() {
        let d = scratch("order");
        put(&d, "MANIFEST.md", "m\n");
        put(&d, "\u{d7ff}", "1\n");
        put_raw(&d, b"\xff", b"2\n");
        put(&d, "\u{e000}", "3\n");
        put(&d, "\u{1f600}", "4\n");
        put_raw(&d, b"\x80", b"5\n");
        let (digest, entries) = compute_bundle_id(&d, None).unwrap();
        assert_eq!(
            digest,
            "a14c36a6c524bdb0cca2f8ae6d6070c11549c6dcde7f773602728277f753438d"
        );
        let firsts: Vec<u32> = keys(&entries)[1..].iter().map(|k| k[0]).collect();
        assert_eq!(firsts, [0xd7ff, 0xdc80, 0xdcff, 0xe000, 0x1f600]);
    }

    #[test]
    fn bundle_id_of_a_run_of_bytes_and_a_nested_name() {
        let d = scratch("run");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"a\x80\x81b", b"x\n");
        assert_eq!(
            compute_bundle_id(&d, None).unwrap().0,
            "f063045eadc01cc2eff2f3d7cf347666d7efa3babb11e95297ade4464f2750bc"
        );
        let d = scratch("nested");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"d\xff/f", b"x\n");
        let (digest, entries) = compute_bundle_id(&d, None).unwrap();
        assert_eq!(
            digest,
            "6da911132ba1f46ecc3a8bb47fd36ee2ae84f1166d613aee1ca29f991f6e9e21"
        );
        assert_eq!(keys(&entries)[1], [0x64, 0xdcff, 0x2f, 0x66]);
    }

    #[test]
    fn a_foreign_field_names_the_entry_by_its_repr() {
        let field = format!("bundle_id: {}\n", "a".repeat(64));
        let d = scratch("foreign-byte");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"\xff.md", field.as_bytes());
        let e = compute_bundle_id(&d, None).unwrap_err();
        assert_eq!(
            e.frame_text(),
            r"ForeignBundleIdFieldError: ('\udcff.md', [0])"
        );
        let d = scratch("foreign-literal");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"\\udcff.md", field.as_bytes());
        let e = compute_bundle_id(&d, None).unwrap_err();
        assert_eq!(
            e.frame_text(),
            r"ForeignBundleIdFieldError: ('\\udcff.md', [0])"
        );
    }

    #[test]
    fn bundle_id_special_names_match_every_code_point() {
        let field = format!("bundle_id: {}\n", "a".repeat(64));
        let d = scratch("special-manifest");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"MANIFEST.md\xff", field.as_bytes());
        let e = compute_bundle_id(&d, None).unwrap_err();
        assert_eq!(
            e.frame_text(),
            r"ForeignBundleIdFieldError: ('MANIFEST.md\udcff', [0])"
        );
        let d = scratch("special-changed");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"CHANGED_FILES.txt\xff", b"no header\n");
        assert_eq!(
            compute_bundle_id(&d, None).unwrap().0,
            "d22f80be4bd60bebe28d4e2cf3956a91a624ccc9f0b1cd4140cf039a6593ba01"
        );
        // The override replaces MANIFEST.md only, never `MANIFEST.md\xff`.
        let d = scratch("special-override");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"MANIFEST.md\xff", b"x\n");
        assert_eq!(
            compute_bundle_id(&d, Some(b"other\n")).unwrap().0,
            "3b6b1dda660a65e5c760279fc8056c16dd8072fbfe6f17a8da01bd1eb05a1b8c"
        );
    }

    #[test]
    fn bundle_id_walk_meets_a_surrogate_before_u_e000() {
        let field = format!("bundle_id: {}\n", "a".repeat(64));
        let d = scratch("walk-e000");
        put(&d, "MANIFEST.md", "m\n");
        put_raw(&d, b"\xff", field.as_bytes());
        put(&d, "\u{e000}", &field);
        let e = compute_bundle_id(&d, None).unwrap_err();
        assert_eq!(
            e.frame_text(),
            r"ForeignBundleIdFieldError: ('\udcff', [0])"
        );
    }

    #[test]
    fn review_request_statement() {
        let d = scratch("rr");
        let id = Value::String(H64.into());
        let e = assert_review_request_states_review_content_id(&d, &id).unwrap_err();
        assert_eq!(e.class(), "MissingReviewContentIdStatementError");
        put(
            &d,
            "REVIEW_REQUEST.md",
            &format!("review_content_id: {H64}\n"),
        );
        assert!(assert_review_request_states_review_content_id(&d, &id).is_ok());
        let e = assert_review_request_states_review_content_id(&d, &Value::Null).unwrap_err();
        assert!(e.message().ends_with("manifest computes None"));
    }
}
