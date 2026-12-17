//! The part of `workflow_backlog.py` that `_classify_declared_backlog` of `workflow_state.py` calls
//! (slice 5j; D-Classify of the backlog file, workflow-2.17.0): `declared_paths` (line 814), the
//! never-raising reader of the repository's declared backlog paths, with `load_declaration`,
//! `_config_backlog` and `path_problem` under it, and `protected_conflicts` (824) and
//! `_conflict_error` (850).
//!
//! `declared_paths` answers `[file, roadmap]` of a valid declaration and the empty list for every
//! other state of the config (absent, unreadable, invalid JSON, a non-object,
//! no `backlog` key, or an invalid declaration). A JSON domain refusal still
//! reaches the caller as a `ValueError` (`DIV-FLOAT`, `DIV-LONE-SURROGATE`,
//! `DIV-NESTING`).
//!
//! BK1 shares the full D-Declare path check with backlog validation and adds the conflict
//! error's next step. BK2 exposes the declaration diagnostics and checks the item registry.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_get, py_iter};
use crate::pyfmt::os::{py_join, py_normalize, read_text, strerror};
use crate::pyfmt::setorder::frozenset_of;
use crate::pyjson::{loads, LoadsError};

/// `CONFIG_REL`.
const CONFIG_REL: &str = "docs/ai-workflow/WORKFLOW_CONFIG.json";
/// `DEFAULT_ROADMAP`.
const DEFAULT_ROADMAP: &str = "docs/ROADMAP.md";
/// `DETAIL_PREFIX`: every item page is under it.
pub const DETAIL_PREFIX: &str = "docs/items/";
/// `REPRESENTATIVE_ITEM_PAGE`.
pub const REPRESENTATIVE_ITEM_PAGE: &str = "docs/items/x.md";

/// `os.lstat(path)` failing with something other than `FileNotFoundError` (`ENOENT`).
fn lstat_not_found(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(2)
}

/// `part in os.listdir(current)` for one listed name: the bytes are equal. A name that is not UTF-8
/// (`surrogateescape` in Python) never equals a `str` part, and no case folding applies.
fn is_listed_name(name: &OsStr, part: &str) -> bool {
    name.as_bytes() == part.as_bytes()
}

/// `path_problem(repo_root, rel) is not None` for a `str` `rel`: the path is not repository-relative
/// with `/`, has an empty, `.` or `..` segment or a control character, lies under `.git/` or
/// `.ai-review/`, has an existing component that is a symbolic link or is spelled differently from
/// its directory entry, or cannot be inspected.
///
/// `parts[0].casefold() in (".git", ".ai-review")` is an ASCII-lowercase comparison: no non-ASCII
/// code point case-folds into a string over the characters of those two names (checked over every
/// code point by `rust/parity/tools/generators_5j/prove_equivalent.py`).
pub fn path_has_problem(repo_root: &Path, rel: &str) -> bool {
    path_problem(repo_root, Some(rel)).is_some()
}

/// The first D-Declare path problem. `None` as a path represents a non-string value.
pub fn path_problem(repo_root: &Path, rel: Option<&str>) -> Option<String> {
    let Some(rel) = rel.filter(|rel| !rel.is_empty()) else {
        return Some("the path is empty".into());
    };
    if rel.starts_with('/') {
        return Some("the path must be repository-relative (no leading `/`)".into());
    }
    if rel.contains('\\') {
        return Some("the path must use `/` separators (no backslash)".into());
    }
    if rel
        .chars()
        .any(|c| (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)))
    {
        return Some("the path contains a control character".into());
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| matches!(*p, "" | "." | "..")) {
        return Some("the path has an empty, `.` or `..` segment".into());
    }
    let first = parts[0];
    if first.is_ascii() && matches!(first.to_ascii_lowercase().as_str(), ".git" | ".ai-review") {
        return Some(format!("the path is under `{first}/`"));
    }
    let mut current = py_normalize(repo_root); // `Path('')` is `.`
    for part in parts {
        let next = py_join(&current, Path::new(part));
        match fs::symlink_metadata(&next) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Some(format!("`{part}` is a symbolic link; name the real path"));
            }
            Ok(_) => {}
            Err(e) if lstat_not_found(&e) => return None,
            Err(e) => return Some(inspect_problem(e)),
        }
        let entries = match fs::read_dir(&current) {
            Ok(entries) => entries,
            Err(e) => return Some(inspect_problem(e)),
        };
        // `os.listdir` reads every entry: a failed entry must fail the listing.
        let mut listed = false;
        for entry in entries {
            match entry {
                Ok(entry) => listed |= is_listed_name(&entry.file_name(), part),
                Err(e) => return Some(inspect_problem(e)),
            }
        }
        if !listed {
            return Some(format!("`{part}` differs in case from the name on disk"));
        }
        current = next;
    }
    None
}

fn inspect_problem(error: std::io::Error) -> String {
    let reason = error
        .raw_os_error()
        .map(strerror)
        .unwrap_or_else(|| error.to_string());
    format!("the path cannot be inspected ({reason})")
}

/// The `backlog` value of the config, `None` for `_MISSING` (the config is absent, unreadable, not
/// valid JSON, not an object or has no such key). A config the reader refuses is the error.
fn config_backlog(repo_root: &Path) -> Result<Option<Value>, WorkflowError> {
    let Ok(text) = read_text(&py_join(repo_root, Path::new(CONFIG_REL))) else {
        return Ok(None);
    };
    match loads(&text) {
        Ok(Value::Object(mut config)) => Ok(config.remove("backlog")),
        Ok(_) | Err(LoadsError::Decode(_) | LoadsError::Value(_)) => Ok(None),
        Err(e) => Err(WorkflowError::from_loads_error(&e)),
    }
}

/// A validated backlog declaration with the default roadmap already resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Declaration {
    pub file: String,
    pub roadmap: String,
    pub generator: Option<Vec<String>>,
}

pub(crate) fn declaration_error(message: impl Into<String>) -> WorkflowError {
    crate::backlog::BacklogError::new(
        "declaration_invalid",
        message,
        "correct the key as `docs/ai-workflow/BACKLOG_FILE.md` says, or remove it to leave the backlog",
    )
    .into()
}

pub fn load_declaration(repo_root: &Path) -> Result<Option<Declaration>, WorkflowError> {
    let Some(raw) = config_backlog(repo_root)? else {
        return Ok(None);
    };
    let Value::Object(raw) = raw else {
        return Err(declaration_error(
            "`backlog` must be an object with `file`, and optionally `roadmap` and `generator`",
        ));
    };
    let mut unknown: Vec<_> = raw
        .keys()
        .filter(|k| !matches!(k.as_str(), "file" | "roadmap" | "generator"))
        .map(String::as_str)
        .collect();
    unknown.sort_unstable();
    if !unknown.is_empty() {
        return Err(declaration_error(format!(
            "`backlog` has unknown key(s): {}",
            unknown.join(", ")
        )));
    }
    let file = raw
        .get("file")
        .ok_or_else(|| declaration_error("`backlog.file` is required"))?;
    let default = Value::String(DEFAULT_ROADMAP.to_owned());
    let roadmap = raw.get("roadmap").unwrap_or(&default);
    let path = |name, value: &Value| {
        let value = value
            .as_str()
            .ok_or_else(|| declaration_error(format!("`backlog.{name}` must be a string path")))?;
        if let Some(problem) = path_problem(repo_root, Some(value)) {
            return Err(declaration_error(format!("`backlog.{name}`: {problem}")));
        }
        Ok(value.to_owned())
    };
    let file = path("file", file)?;
    let roadmap = path("roadmap", roadmap)?;
    if file == roadmap {
        return Err(declaration_error(
            "`backlog.file` and `backlog.roadmap` must differ",
        ));
    }
    let generator = raw
        .get("generator")
        .map(|value| {
            value
                .as_array()
                .filter(|args| !args.is_empty())
                .and_then(|args| {
                    args.iter()
                        .map(|arg| arg.as_str().filter(|s| !s.is_empty()).map(str::to_owned))
                        .collect()
                })
                .ok_or_else(|| {
                    declaration_error(
                        "`backlog.generator` must be a non-empty array of non-empty strings",
                    )
                })
        })
        .transpose()?;
    Ok(Some(Declaration {
        file,
        roadmap,
        generator,
    }))
}

/// The classifier suppresses declaration errors and preserves JSON domain refusals.
pub fn declared_paths(repo_root: Option<&Path>) -> Result<Vec<String>, WorkflowError> {
    match repo_root.map(load_declaration).transpose() {
        Ok(Some(Some(d))) => Ok(vec![d.file, d.roadmap]),
        Err(err) if err.class() != "BacklogError" => Err(err),
        _ => Ok(Vec::new()),
    }
}

pub fn check_declaration_conflict(
    root: &Path,
    declaration: &Declaration,
    item: &str,
) -> Result<(), WorkflowError> {
    let directory = py_join(root, Path::new("docs/ai-workflow/registry"));
    let path = py_join(&directory, Path::new(&format!("{item}-artifacts.json")));
    let Ok(text) = read_text(&path) else {
        return Ok(());
    };
    let artifacts = match loads(&text) {
        Ok(value @ Value::Object(_)) => value,
        Ok(_) | Err(LoadsError::Decode(_) | LoadsError::Value(_)) => return Ok(()),
        Err(error) => return Err(WorkflowError::from_loads_error(&error)),
    };
    let paths = [
        declaration.file.clone(),
        declaration.roadmap.clone(),
        REPRESENTATIVE_ITEM_PAGE.to_owned(),
    ];
    let conflicts = protected_conflicts(&paths, &artifacts)?;
    if conflicts.is_empty() {
        Ok(())
    } else {
        Err(conflict_error(&conflicts))
    }
}

fn builtin(class: &'static str, message: String) -> WorkflowError {
    WorkflowError::builtin(class, message)
}

fn not_a_str_attribute(value: &Value, attribute: &str) -> WorkflowError {
    builtin(
        "AttributeError",
        format!(
            "'{}' object has no attribute '{attribute}'",
            crate::pyfmt::py_type_name(value)
        ),
    )
}

/// `path.startswith(prefixes)` for a `tuple` of decoded values: each element is tried in order, so
/// a non-`str` element that is reached before a match is a `TypeError`.
fn starts_with_any(path: &str, prefixes: &[Value]) -> Result<bool, WorkflowError> {
    for prefix in prefixes {
        match prefix {
            Value::String(p) if path.starts_with(p.as_str()) => return Ok(true),
            Value::String(_) => {}
            other => {
                return Err(builtin(
                    "TypeError",
                    format!(
                        "tuple for startswith must only contain str, not {}",
                        crate::pyfmt::py_type_name(other)
                    ),
                ))
            }
        }
    }
    Ok(false)
}

/// `x.startswith(DETAIL_PREFIX)` for a decoded value: `AttributeError` for a non-`str`.
fn under_detail_prefix(value: &Value) -> Result<bool, WorkflowError> {
    match value {
        Value::String(s) => Ok(s.starts_with(DETAIL_PREFIX)),
        other => Err(not_a_str_attribute(other, "startswith")),
    }
}

/// A falsy decoded value: `declaration.get(stage) or {}`.
fn truthy(value: &Value) -> bool {
    crate::pyfmt::py_truthy(value)
}

/// `protected_conflicts(paths, declaration)`: the `(stage, path)` pairs among `paths` (and, for a
/// path under the item-page prefix, the exact protected paths and the protected prefixes under that
/// prefix) that the artifact `declaration` classifies as protected.
pub fn protected_conflicts(
    paths: &[String],
    declaration: &Value,
) -> Result<Vec<(String, String)>, WorkflowError> {
    let mut found: Vec<(String, String)> = Vec::new();
    let under_pages = paths.iter().any(|p| p.starts_with(DETAIL_PREFIX));
    for stage in ["plan_stage", "implementation_stage"] {
        let empty = Value::Object(serde_json::Map::new());
        let half = match py_get(declaration, stage)? {
            Some(h) if truthy(h) => h,
            _ => &empty,
        };
        // `half.get(key) or ()`
        let listed = |key: &str| -> Result<Value, WorkflowError> {
            match py_get(half, key)? {
                Some(v) if truthy(v) => Ok(v.clone()),
                _ => Ok(Value::Array(Vec::new())),
            }
        };
        // `set(...)`: iterated in CPython's slot order when no member is a `str`, else in document
        // order (DIV-HASH-SEED-ORDER), which decides the operands of `sorted`'s `TypeError`
        let exact = frozenset_of(&listed("protected_paths")?)?;
        let prefixes = py_iter(&listed("protected_prefixes")?)?;
        for path in paths {
            let direct = exact.contains(&Value::String(path.clone()));
            if direct || (!prefixes.is_empty() && starts_with_any(path, &prefixes)?) {
                found.push((stage.to_owned(), path.clone()));
            }
        }
        if under_pages {
            // an item page can be any file under the prefix, not only the representative one
            let sorted = crate::pyfmt::ops::py_sorted(&exact.order())?;
            for path in &sorted {
                if under_detail_prefix(path)? {
                    let pair = (
                        stage.to_owned(),
                        path.as_str().unwrap_or_default().to_owned(),
                    );
                    if !found.contains(&pair) {
                        found.push(pair);
                    }
                }
            }
            for prefix in &prefixes {
                if under_detail_prefix(prefix)? && prefix.as_str() != Some(DETAIL_PREFIX) {
                    let pair = (
                        stage.to_owned(),
                        prefix.as_str().unwrap_or_default().to_owned(),
                    );
                    if !found.contains(&pair) {
                        found.push(pair);
                    }
                }
            }
        }
    }
    Ok(found)
}

/// `_conflict_error(conflicts)`: a `BacklogError` with the code `declaration_conflict`.
pub fn conflict_error(conflicts: &[(String, String)]) -> WorkflowError {
    let named: Vec<String> = conflicts
        .iter()
        .map(|(stage, path)| format!("`{path}` ({})", stage.replace('_', " ")))
        .collect();
    let message = format!(
        "the declared backlog paths are protected by the work item's artifact declaration: {}",
        named.join(", ")
    );
    crate::backlog::BacklogError::new(
        "declaration_conflict",
        message,
        concat!(
            "move the path out of the protected area in the `backlog` key ",
            "(`docs/backlog.yaml` and `docs/ROADMAP.md` are never protected), then retry",
        ),
    )
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(name: &str) -> crate::testdir::TestDir {
        let dir = crate::testdir::TestDir::new(&format!("backlog-decl-{name}"));
        fs::create_dir_all(dir.join("docs/ai-workflow")).unwrap();
        dir
    }

    fn write_config(root: &Path, text: &str) {
        fs::write(root.join(CONFIG_REL), text).unwrap();
    }

    #[test]
    fn a_valid_declaration_names_its_two_paths() {
        let root = scratch("valid");
        write_config(&root, r#"{"backlog": {"file": "docs/backlog.yaml"}}"#);
        assert_eq!(
            declared_paths(Some(&root)).unwrap(),
            ["docs/backlog.yaml", "docs/ROADMAP.md"]
        );
        write_config(
            &root,
            r#"{"backlog": {"file": "b.yaml", "roadmap": "r.md", "generator": ["x"]}}"#,
        );
        assert_eq!(declared_paths(Some(&root)).unwrap(), ["b.yaml", "r.md"]);
    }

    #[test]
    fn every_other_state_is_the_empty_list() {
        let root = scratch("invalid");
        let cases = [
            "",
            "not json",
            "[]",
            r#"{"backlog": 5}"#,
            r#"{"other": 1}"#,
            r#"{"backlog": {}}"#,
            r#"{"backlog": {"file": "a", "extra": 1}}"#,
            r#"{"backlog": {"file": 5}}"#,
            r#"{"backlog": {"file": "a", "roadmap": "a"}}"#,
            r#"{"backlog": {"file": "a", "generator": []}}"#,
            r#"{"backlog": {"file": "a", "generator": [""]}}"#,
            r#"{"backlog": {"file": "a", "generator": "x"}}"#,
            r#"{"backlog": {"file": "/abs"}}"#,
            r#"{"backlog": {"file": "a/../b"}}"#,
            r#"{"backlog": {"file": ".GIT/x"}}"#,
            r#"{"backlog": {"file": ".ai-review"}}"#,
        ];
        for text in cases {
            write_config(&root, text);
            assert!(declared_paths(Some(&root)).unwrap().is_empty(), "{text}");
        }
        assert!(declared_paths(None).unwrap().is_empty());
        let absent = scratch("absent");
        assert!(declared_paths(Some(&absent)).unwrap().is_empty());
    }

    #[test]
    fn a_float_elsewhere_in_the_config_is_refused_where_python_reads_it() {
        let root = scratch("float");
        write_config(&root, r#"{"x": 1.5, "backlog": {"file": "a"}}"#);
        let e = declared_paths(Some(&root)).unwrap_err();
        assert_eq!(e.class(), "ValueError");
    }

    #[test]
    fn the_path_rule_checks_the_directory_entries() {
        let root = scratch("entries");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("docs/Backlog.yaml"), "").unwrap();
        std::os::unix::fs::symlink("Backlog.yaml", root.join("docs/link.yaml")).unwrap();
        assert!(!path_has_problem(&root, "docs/Backlog.yaml"));
        assert!(!path_has_problem(&root, "docs/missing.yaml"));
        // a name that differs only in case is another name on this (case sensitive) file system
        assert!(!path_has_problem(&root, "docs/backlog.yaml"));
        assert!(path_has_problem(&root, "docs/link.yaml"));
        assert!(path_has_problem(&root, "docs/Backlog.yaml/x"));
    }

    #[test]
    fn a_name_lstat_finds_and_the_listing_lacks_is_a_problem() {
        // Python's line 430 on a case-sensitive file system: `/proc/<tid>` of a thread that is not
        // the process's leader exists for `lstat` and is not listed in `/proc`
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let (stop_tx, stop_rx) = std::sync::mpsc::channel::<()>();
        let handle = std::thread::spawn(move || {
            let link = fs::read_link("/proc/thread-self").unwrap();
            let tid = link.file_name().unwrap().to_str().unwrap().to_owned();
            tx.send(tid).unwrap();
            let _ = stop_rx.recv();
        });
        let tid = rx.recv().unwrap();
        let pid = std::process::id().to_string();
        assert_ne!(tid, pid);
        assert!(fs::symlink_metadata(format!("/proc/{tid}")).is_ok());
        assert_eq!(
            path_problem(Path::new("/proc"), Some(&tid)),
            Some(format!("`{tid}` differs in case from the name on disk")),
        );
        assert!(path_has_problem(Path::new("/proc"), &format!("{tid}/comm")));
        assert!(!path_has_problem(
            Path::new("/proc"),
            &format!("{pid}/comm")
        ));
        stop_tx.send(()).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn a_listed_name_matches_only_byte_for_byte() {
        use std::os::unix::ffi::OsStrExt;
        assert!(is_listed_name(OsStr::new("Backlog.yaml"), "Backlog.yaml"));
        assert!(!is_listed_name(OsStr::new("Backlog.yaml"), "backlog.yaml"));
        assert!(!is_listed_name(OsStr::new("STRASSE"), "straße"));
        // a name that is not UTF-8 equals no `str`, not even its lossy decoding
        assert!(!is_listed_name(OsStr::from_bytes(b"a\xff"), "a\u{fffd}"));
        assert!(!is_listed_name(OsStr::new("ab"), "a"));
    }

    #[test]
    fn sorted_protected_paths_follow_the_set_order() {
        let sorted_error = |members: Value| {
            let declaration = json!({"plan_stage": {"protected_paths": members}});
            protected_conflicts(&[REPRESENTATIVE_ITEM_PAGE.to_owned()], &declaration)
                .unwrap_err()
                .frame_text()
        };
        // no `str`: CPython's slot order, `None` (slot 0) before `1` (slot 1), whatever the order
        // of the list
        for members in [json!([1, null]), json!([null, 1])] {
            assert_eq!(
                sorted_error(members),
                "TypeError: '<' not supported between instances of 'int' and 'NoneType'"
            );
        }
        assert_eq!(
            sorted_error(json!([true, null])),
            "TypeError: '<' not supported between instances of 'bool' and 'NoneType'"
        );
        // a `str` among them: document order (DIV-HASH-SEED-ORDER), so the list's order decides
        assert_eq!(
            sorted_error(json!(["docs/items/a.md", 1])),
            "TypeError: '<' not supported between instances of 'int' and 'str'"
        );
        assert_eq!(
            sorted_error(json!([1, "docs/items/a.md"])),
            "TypeError: '<' not supported between instances of 'str' and 'int'"
        );
    }

    #[test]
    fn item_pages_are_looked_for_only_when_a_probed_path_is_under_the_prefix() {
        // both Python callers probe `docs/items/x.md` (`_classify_declared_backlog` and
        // `check_declaration_conflict`, line 871), so neither reaches the other branch; this test
        // covers it for the function's own contract
        let declaration = json!({"plan_stage": {
            "protected_paths": ["docs/items/a.md"], "protected_prefixes": ["docs/items/sub/"]}});
        let outside = vec!["docs/backlog.yaml".to_owned()];
        assert!(protected_conflicts(&outside, &declaration)
            .unwrap()
            .is_empty());
        let inside = vec![REPRESENTATIVE_ITEM_PAGE.to_owned()];
        assert_eq!(
            protected_conflicts(&inside, &declaration).unwrap(),
            vec![
                ("plan_stage".to_owned(), "docs/items/a.md".to_owned()),
                ("plan_stage".to_owned(), "docs/items/sub/".to_owned()),
            ]
        );
    }

    #[test]
    fn conflicts_name_the_protected_declared_paths() {
        let declaration = json!({
            "plan_stage": {"protected_paths": ["docs/backlog.yaml"]},
            "implementation_stage": {"protected_prefixes": {"docs/": "all"}},
        });
        let paths = vec![
            "docs/backlog.yaml".to_owned(),
            REPRESENTATIVE_ITEM_PAGE.to_owned(),
        ];
        let found = protected_conflicts(&paths, &declaration).unwrap();
        assert_eq!(
            conflict_error(&found).message(),
            "the declared backlog paths are protected by the work item's artifact declaration: \
             `docs/backlog.yaml` (plan stage), `docs/backlog.yaml` (implementation stage), \
             `docs/items/x.md` (implementation stage)"
        );
        // the code of the `BacklogError` is an attribute, which no parity frame shows
        assert_eq!(
            conflict_error(&found).attr("code"),
            Some(&crate::errors::Attr::Str("declaration_conflict".to_owned()))
        );
        let bad = json!({"plan_stage": {"protected_prefixes": [1]}});
        assert_eq!(
            protected_conflicts(&paths, &bad).unwrap_err().frame_text(),
            "TypeError: tuple for startswith must only contain str, not int"
        );
    }
}
