//! The part of `workflow_backlog.py` that `_classify_declared_backlog` of `workflow_state.py` calls
//! (slice 5j; D-Classify of the backlog file, workflow-2.17.0): `declared_paths` (line 814), the
//! never-raising reader of the repository's declared backlog paths, with `load_declaration`,
//! `_config_backlog` and `path_problem` under it, and `protected_conflicts` (824) and
//! `_conflict_error` (850). The rest of that module is not part of this slice.
//!
//! `declared_paths` answers `[file, roadmap]` of a valid declaration and the empty list for every
//! other state of the config (absent, unreadable, not JSON, not an object, no `backlog` key, an
//! invalid declaration), so the text of a problem never reaches a caller and only whether there is
//! one is ported. The single exception is a config the reader refuses and Python reads
//! (`DIV-FLOAT`, `DIV-LONE-SURROGATE`, `DIV-NESTING`): the refusal is a `ValueError` here.

use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use serde_json::Value;

use crate::errors::WorkflowError;
use crate::pyfmt::ops::{py_get, py_iter, PySet};
use crate::pyfmt::os::{py_join, py_normalize, read_text};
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

/// `path_problem(repo_root, rel) is not None` for a `str` `rel`: the path is not repository-relative
/// with `/`, has an empty, `.` or `..` segment or a control character, lies under `.git/` or
/// `.ai-review/`, has an existing component that is a symbolic link or is spelled differently from
/// its directory entry, or cannot be inspected.
///
/// `parts[0].casefold() in (".git", ".ai-review")` is an ASCII-lowercase comparison: no non-ASCII
/// code point case-folds into a string over the characters of those two names (checked over every
/// code point by `rust/parity/tools/generators_5j/prove_equivalent.py`).
pub fn path_has_problem(repo_root: &Path, rel: &str) -> bool {
    if rel.is_empty() || rel.starts_with('/') || rel.contains('\\') {
        return true;
    }
    if rel
        .chars()
        .any(|c| (c as u32) < 0x20 || (0x7f..=0x9f).contains(&(c as u32)))
    {
        return true;
    }
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.iter().any(|p| matches!(*p, "" | "." | "..")) {
        return true;
    }
    let first = parts[0];
    if first.is_ascii() && matches!(first.to_ascii_lowercase().as_str(), ".git" | ".ai-review") {
        return true;
    }
    let mut current = py_normalize(repo_root); // `Path('')` is `.`
    for part in parts {
        match fs::symlink_metadata(py_join(&current, Path::new(part))) {
            Ok(meta) if meta.file_type().is_symlink() => return true,
            Ok(_) => {}
            Err(e) if lstat_not_found(&e) => return false,
            Err(_) => return true,
        }
        match fs::read_dir(&current) {
            Ok(entries) => {
                let listed = entries
                    .filter_map(Result::ok)
                    .any(|e| e.file_name().as_bytes() == part.as_bytes());
                if !listed {
                    return true;
                }
            }
            Err(_) => return true,
        }
        current = py_join(&current, Path::new(part));
    }
    false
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
        Err(e) => Err(WorkflowError::builtin("ValueError", e.message().to_owned())),
    }
}

/// `declared_paths(repo_root)`: `[file, roadmap]` of a valid declaration, else `[]`. `None` is a
/// root `Path()` cannot be made from (not a `str`): every step then fails inside the reader's own
/// `except Exception`, and the answer is `[]`.
pub fn declared_paths(repo_root: Option<&Path>) -> Result<Vec<String>, WorkflowError> {
    let Some(repo_root) = repo_root else {
        return Ok(Vec::new());
    };
    let Some(raw) = config_backlog(repo_root)? else {
        return Ok(Vec::new());
    };
    let Value::Object(raw) = raw else {
        return Ok(Vec::new());
    };
    if raw
        .keys()
        .any(|k| !matches!(k.as_str(), "file" | "roadmap" | "generator"))
    {
        return Ok(Vec::new());
    }
    let Some(file) = raw.get("file") else {
        return Ok(Vec::new());
    };
    let roadmap = raw
        .get("roadmap")
        .cloned()
        .unwrap_or_else(|| Value::String(DEFAULT_ROADMAP.to_owned()));
    let (Value::String(file), Value::String(roadmap)) = (file, &roadmap) else {
        return Ok(Vec::new());
    };
    if path_has_problem(repo_root, file) || path_has_problem(repo_root, roadmap) || file == roadmap
    {
        return Ok(Vec::new());
    }
    if let Some(generator) = raw.get("generator") {
        let valid = generator.as_array().is_some_and(|g| {
            !g.is_empty() && g.iter().all(|a| a.as_str().is_some_and(|s| !s.is_empty()))
        });
        if !valid {
            return Ok(Vec::new());
        }
    }
    Ok(vec![file.clone(), roadmap.clone()])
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
        let listed = |key: &str| -> Result<Vec<Value>, WorkflowError> {
            match py_get(half, key)? {
                Some(v) if truthy(v) => py_iter(v),
                _ => Ok(Vec::new()),
            }
        };
        let exact = PySet::of(&listed("protected_paths")?)?;
        let prefixes = listed("protected_prefixes")?;
        for path in paths {
            let direct = exact.contains(&Value::String(path.clone()))?;
            if direct || (!prefixes.is_empty() && starts_with_any(path, &prefixes)?) {
                found.push((stage.to_owned(), path.clone()));
            }
        }
        if under_pages {
            // an item page can be any file under the prefix, not only the representative one
            let sorted = crate::pyfmt::ops::py_sorted(exact.items())?;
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
    let mut error = WorkflowError::stdlib("BacklogError", message);
    error.set_attr(
        "code",
        crate::errors::Attr::Str("declaration_conflict".to_owned()),
    );
    error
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
    fn item_pages_are_looked_for_only_when_a_probed_path_is_under_the_prefix() {
        // `_classify_declared_backlog` always probes `docs/items/x.md`, so the parity cases cannot
        // reach the other branch; Python's other caller (`check_declaration_conflict`) can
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
