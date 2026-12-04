//! Optional-finding dispositions: the dispositions file and the completed-milestone record
//! (`D-Dispositions`, `D-Record`): paths, the per-entry validation, the file read, the report
//! over the state's findings ledger, the markdown record and its write.
//!
//! File IO without git: `Path.exists`, `Path.read_text`, `mkdir` and `Path.write_text`.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::constants::{FINDING_DISPOSITIONS, FINDING_DISPOSITIONS_SCHEMA_VERSION};
use crate::errors::WorkflowError;
use crate::pyfmt::conv::{py_getitem, refuse_nul_path};
use crate::pyfmt::ops::{py_get, py_items, py_iter, py_subscript};
use crate::pyfmt::os::{
    mkdir_parents_exist_ok, path_text, py_exists, py_join, py_parent, read_text, write_text,
    ReadTextFail,
};
use crate::pyfmt::{
    is_space, py_eq, py_repr_value, py_split_ws, py_str_value, py_strip, py_truthy,
};
use crate::pyjson::loads;

use super::raise;

/// `finding_dispositions_path(work_item_id)` (line 16670):
/// `docs/ai-workflow/registry/<id>-dispositions.json`.
pub fn finding_dispositions_path(work_item_id: &Value) -> PathBuf {
    py_join(
        Path::new("docs/ai-workflow/registry"),
        Path::new(&format!("{}-dispositions.json", py_str_value(work_item_id))),
    )
}

/// `finding_dispositions_record_path(work_item_id)` (line 16674):
/// `docs/milestones/completed/<id>-findings.md`.
pub fn finding_dispositions_record_path(work_item_id: &Value) -> PathBuf {
    py_join(
        Path::new("docs/milestones/completed"),
        Path::new(&format!("{}-findings.md", py_str_value(work_item_id))),
    )
}

/// `_FINDING_LINK_RE.match(link)`: `^(https://\S+|[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+#[0-9]+)$`, where
/// `$` also matches before one final newline.
fn finding_link_matches(link: &str) -> bool {
    let body = link.strip_suffix('\n').unwrap_or(link);
    if let Some(rest) = body.strip_prefix("https://") {
        // the unstripped text must read `\S+` up to the end or a final newline
        if !rest.is_empty() && rest.chars().all(|c| !is_space(c)) {
            return true;
        }
    }
    let class = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '.' || c == '-';
    let Some((owner, rest)) = body.split_once('/') else {
        return false;
    };
    let Some((repo, number)) = rest.split_once('#') else {
        return false;
    };
    !owner.is_empty()
        && owner.chars().all(class)
        && !repo.is_empty()
        && repo.chars().all(class)
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
}

/// `_finding_disposition_problems(key, entry)` (line 16678): what is wrong with one dispositions
/// entry, as the texts `read_finding_dispositions` joins; empty when it is valid.
pub fn finding_disposition_problems(
    key: &Value,
    entry: &Value,
) -> Result<Vec<String>, WorkflowError> {
    let wh = format!("dispositions[{}]", py_repr_value(key));
    if !entry.is_object() {
        return Ok(vec![format!("{wh} must be an object")]);
    }
    let disposition = py_get(entry, "disposition")?.unwrap_or(&Value::Null);
    let known =
        matches!(disposition, Value::String(s) if FINDING_DISPOSITIONS.contains(&s.as_str()));
    if !known {
        return Ok(vec![format!(
            "{wh}.disposition must be one of ['fixed', 'dropped', 'follow-up'], not {}",
            py_repr_value(disposition)
        )]);
    }
    if disposition.as_str() == Some("dropped") {
        let reason = py_get(entry, "reason")?.unwrap_or(&Value::Null);
        if !matches!(reason, Value::String(r) if !py_strip(r).is_empty()) {
            return Ok(vec![format!(
                "{wh}: a dropped finding needs a non-empty reason"
            )]);
        }
    }
    if disposition.as_str() == Some("follow-up") {
        let link = py_get(entry, "link")?.unwrap_or(&Value::Null);
        if !matches!(link, Value::String(l) if finding_link_matches(l)) {
            return Ok(vec![format!(
                "{wh}: a follow-up needs a link, https://... or owner/repo#N, not {}",
                py_repr_value(link)
            )]);
        }
    }
    Ok(Vec::new())
}

fn invalid(message: String) -> WorkflowError {
    raise("InvalidFindingDispositionsError", message)
}

/// `read_finding_dispositions(repo_root, work_item_id)` (line 16696): the `dispositions` object of
/// the item's dispositions file, `{}` when the file does not exist;
/// `InvalidFindingDispositionsError` naming every problem otherwise.
pub fn read_finding_dispositions(
    repo_root: &str,
    work_item_id: &Value,
) -> Result<Map<String, Value>, WorkflowError> {
    let path = py_join(
        Path::new(repo_root),
        &finding_dispositions_path(work_item_id),
    );
    let shown = path_text(&path);
    if !py_exists(&path) {
        return Ok(Map::new());
    }
    let text = match read_text(&path) {
        Ok(t) => t,
        Err(ReadTextFail::Os(f)) => {
            return Err(invalid(format!(
                "{shown}: not readable JSON ({})",
                f.text(&path)
            )))
        }
        Err(ReadTextFail::Decode(e)) => {
            return Err(invalid(format!("{shown}: not readable JSON ({e})")))
        }
    };
    let data = loads(&text)
        .map_err(|e| invalid(format!("{shown}: not readable JSON ({})", e.message())))?;
    let Value::Object(map) = &data else {
        return Err(invalid(format!("{shown}: must be a JSON object")));
    };
    let mut problems: Vec<String> = Vec::new();
    let schema = map.get("schema_version").unwrap_or(&Value::Null);
    if !py_eq(schema, &Value::from(FINDING_DISPOSITIONS_SCHEMA_VERSION)) {
        problems.push(format!(
            "schema_version must be {FINDING_DISPOSITIONS_SCHEMA_VERSION}"
        ));
    }
    let recorded = map.get("work_item_id").unwrap_or(&Value::Null);
    if !py_eq(recorded, work_item_id) {
        problems.push(format!(
            "work_item_id must be {}, not {}",
            py_repr_value(work_item_id),
            py_repr_value(recorded)
        ));
    }
    let dispositions = match map.get("dispositions") {
        Some(Value::Object(d)) => d.clone(),
        _ => {
            problems.push("dispositions must be an object".to_string());
            Map::new()
        }
    };
    for (key, entry) in &dispositions {
        problems.extend(finding_disposition_problems(
            &Value::String(key.clone()),
            entry,
        )?);
    }
    if !problems.is_empty() {
        return Err(invalid(format!("{shown}: {}", problems.join("; "))));
    }
    Ok(dispositions)
}

/// `finding_dispositions_report(repo_root, state, work_item_id)` (line 16726): every recorded
/// finding as `{key, text, raised, disposition}` (`disposition` is `null` without one), in key
/// order. A malformed dispositions file raises.
pub fn finding_dispositions_report(
    repo_root: &str,
    state: &Value,
    work_item_id: &Value,
) -> Result<Vec<Value>, WorkflowError> {
    let work_items = py_subscript(state, "work_items")?.clone();
    let item = py_getitem(&work_items, work_item_id)?;
    let ledger = py_get(&item, "optional_findings")?
        .cloned()
        .unwrap_or(Value::Null);
    let ledger = if py_truthy(&ledger) {
        ledger
    } else {
        Value::Object(Map::new())
    };
    let dispositions = if py_truthy(&ledger) {
        read_finding_dispositions(repo_root, work_item_id)?
    } else {
        Map::new()
    };
    let mut entries = py_items(&ledger)?;
    // `sorted(ledger.items())`: the keys are distinct strings, so the entries are never compared
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut report = Vec::new();
    for (key, entry) in entries {
        let mut row = Map::new();
        row.insert("key".into(), Value::String(key.clone()));
        row.insert("text".into(), py_subscript(entry, "text")?.clone());
        row.insert("raised".into(), py_subscript(entry, "raised")?.clone());
        row.insert(
            "disposition".into(),
            dispositions.get(key).cloned().unwrap_or(Value::Null),
        );
        report.push(Value::Object(row));
    }
    Ok(report)
}

/// `_table_cell(text)` (line 16778): whitespace collapsed, `|` escaped.
pub fn table_cell(text: &Value) -> String {
    py_split_ws(&py_str_value(text))
        .join(" ")
        .replace('|', "\\|")
}

/// `render_finding_dispositions(repo_root, state, work_item_id)` (line 16782): the
/// completed-milestone findings record, `None` when the item recorded no finding.
pub fn render_finding_dispositions(
    repo_root: &str,
    state: &Value,
    work_item_id: &Value,
) -> Result<Option<String>, WorkflowError> {
    let report = finding_dispositions_report(repo_root, state, work_item_id)?;
    if report.is_empty() {
        return Ok(None);
    }
    let mut lines: Vec<String> = vec![
        format!("# Optional findings: {}", py_str_value(work_item_id)),
        String::new(),
        "| Key | Raised | Finding | Disposition | Reason or link |".to_string(),
        "| --- | --- | --- | --- | --- |".to_string(),
    ];
    for item in &report {
        let mut raised = Vec::new();
        for r in py_iter(py_subscript(item, "raised")?)? {
            raised.push(format!(
                "{} {} round {}",
                py_str_value(py_subscript(&r, "stage")?),
                py_str_value(py_subscript(&r, "role")?),
                py_str_value(py_subscript(&r, "round")?)
            ));
        }
        let raised = raised.join("; ");
        let disposition = py_subscript(item, "disposition")?;
        let disposition = if py_truthy(disposition) {
            disposition.clone()
        } else {
            json!({})
        };
        let mut detail = Value::String(String::new());
        for name in ["reason", "link", "note"] {
            let v = py_get(&disposition, name)?.cloned().unwrap_or(Value::Null);
            if py_truthy(&v) {
                detail = v;
                break;
            }
        }
        let verdict = py_get(&disposition, "disposition")?
            .cloned()
            .unwrap_or_else(|| Value::String("none".to_string()));
        let cells = [
            py_subscript(item, "key")?.clone(),
            Value::String(raised),
            py_subscript(item, "text")?.clone(),
            verdict,
            detail,
        ];
        lines.push(format!(
            "| {} |",
            cells.iter().map(table_cell).collect::<Vec<_>>().join(" | ")
        ));
    }
    let known: Vec<&str> = report
        .iter()
        .filter_map(|i| i.get("key").and_then(Value::as_str))
        .collect();
    let mut unmatched: Vec<String> = read_finding_dispositions(repo_root, work_item_id)?
        .keys()
        .filter(|k| !known.contains(&k.as_str()))
        .cloned()
        .collect();
    unmatched.sort();
    if !unmatched.is_empty() {
        lines.push(String::new());
        lines.push(format!(
            "Dispositions that matched no recorded finding: {}",
            unmatched.join(", ")
        ));
    }
    Ok(Some(lines.join("\n") + "\n"))
}

/// `write_finding_dispositions_record(repo_root, state, work_item_id)` (line 16806): writes the
/// record and returns the repository-relative paths the completion commit stages (the record,
/// then the dispositions file when it exists); nothing is written and `[]` returned for an empty
/// ledger.
pub fn write_finding_dispositions_record(
    repo_root: &str,
    state: &Value,
    work_item_id: &Value,
) -> Result<Vec<PathBuf>, WorkflowError> {
    let Some(text) = render_finding_dispositions(repo_root, state, work_item_id)? else {
        return Ok(Vec::new());
    };
    let record = finding_dispositions_record_path(work_item_id);
    let full = py_join(Path::new(repo_root), &record);
    // a NUL is a `ValueError` from `mkdir` (the parent) and from `open` (the file)
    let parent = py_parent(&full);
    refuse_nul_path(&parent, Some("mkdir"))?;
    mkdir_parents_exist_ok(&parent)?;
    refuse_nul_path(&full, None)?;
    write_text(&full, &text)?;
    let mut paths = vec![record];
    let dispositions = finding_dispositions_path(work_item_id);
    if py_exists(&py_join(Path::new(repo_root), &dispositions)) {
        paths.push(dispositions);
    }
    Ok(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        for ok in [
            "https://x",
            "https://x/y?z=1\n",
            "own/repo#12",
            "a.b-c_d/e#1\n",
        ] {
            assert!(finding_link_matches(ok), "{ok:?}");
        }
        for bad in [
            "https://",
            "https://\n",
            "https://a b",
            "http://x",
            "own/repo",
            "own/repo#",
            "own/repo#x",
            "/repo#1",
            "own//repo#1",
            "own/repo#1\n\n",
            "own/re po#1",
            "https://x\n\n",
            "a/b#1 ",
        ] {
            assert!(!finding_link_matches(bad), "{bad:?}");
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wf-disp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs/ai-workflow/registry")).unwrap();
        dir
    }

    fn state() -> Value {
        json!({"work_items": {"w": {"optional_findings": {
            "F-b": {"text": "second | one", "raised": [{"stage": "plan", "role": "local", "round": 2}]},
            "F-a": {"text": "first", "raised": [{"stage": "implementation", "role": "external", "round": 1}]},
        }}}})
    }

    #[test]
    fn report_render_and_write_roundtrip() {
        let dir = scratch("roundtrip");
        let root = dir.to_str().unwrap();
        let file = dir.join("docs/ai-workflow/registry/w-dispositions.json");
        std::fs::write(
            &file,
            r#"{"schema_version": 1, "work_item_id": "w", "dispositions": {
                "F-a": {"disposition": "fixed"},
                "F-zz": {"disposition": "dropped", "reason": "gone"}}}"#,
        )
        .unwrap();
        let id = json!("w");
        let report = finding_dispositions_report(root, &state(), &id).unwrap();
        assert_eq!(report[0]["key"], "F-a");
        assert_eq!(report[0]["disposition"], json!({"disposition": "fixed"}));
        assert_eq!(report[1]["disposition"], Value::Null);
        let text = render_finding_dispositions(root, &state(), &id)
            .unwrap()
            .unwrap();
        assert!(text.starts_with("# Optional findings: w\n\n| Key |"));
        assert!(text.contains("| F-b | plan local round 2 | second \\| one | none |  |\n"));
        assert!(text.ends_with("\nDispositions that matched no recorded finding: F-zz\n"));
        let paths = write_finding_dispositions_record(root, &state(), &id).unwrap();
        let shown: Vec<&[u8]> = paths
            .iter()
            .map(|p| std::os::unix::ffi::OsStrExt::as_bytes(p.as_os_str()))
            .collect();
        assert_eq!(
            shown,
            vec![
                &b"docs/milestones/completed/w-findings.md"[..],
                &b"docs/ai-workflow/registry/w-dispositions.json"[..]
            ]
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("docs/milestones/completed/w-findings.md")).unwrap(),
            text
        );
        // an empty ledger writes nothing and answers `[]`
        let empty = json!({"work_items": {"w": {}}});
        assert!(write_finding_dispositions_record(root, &empty, &id)
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_refusals_name_the_file_and_every_problem() {
        let dir = scratch("refusals");
        let root = dir.to_str().unwrap();
        let file = dir.join("docs/ai-workflow/registry/w-dispositions.json");
        let shown = file.to_str().unwrap().to_string();
        let id = json!("w");
        assert!(read_finding_dispositions(root, &id).unwrap().is_empty());
        std::fs::write(&file, "{").unwrap();
        let e = read_finding_dispositions(root, &id).unwrap_err();
        assert!(e
            .message()
            .starts_with(&format!("{shown}: not readable JSON (Expecting")));
        std::fs::write(&file, "[1]").unwrap();
        assert_eq!(
            read_finding_dispositions(root, &id).unwrap_err().message(),
            format!("{shown}: must be a JSON object")
        );
        std::fs::write(
            &file,
            r#"{"schema_version": 2, "work_item_id": "z", "dispositions": {"F-1": 5}}"#,
        )
        .unwrap();
        assert_eq!(
            read_finding_dispositions(root, &id).unwrap_err().message(),
            format!(
                "{shown}: schema_version must be 1; work_item_id must be 'w', not 'z'; \
                 dispositions['F-1'] must be an object"
            )
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cells() {
        assert_eq!(table_cell(&json!("a  b|c\n d")), "a b\\|c d");
        assert_eq!(table_cell(&json!(5)), "5");
        assert_eq!(table_cell(&json!(null)), "None");
    }

    #[test]
    fn problems() {
        let p = |entry: Value| finding_disposition_problems(&json!("F-1"), &entry).unwrap();
        assert_eq!(p(json!(1)), vec!["dispositions['F-1'] must be an object"]);
        assert!(p(json!({"disposition": "fixed"})).is_empty());
        assert_eq!(
            p(json!({"disposition": "?"})),
            vec!["dispositions['F-1'].disposition must be one of ['fixed', 'dropped', 'follow-up'], not '?'"]
        );
        assert_eq!(
            p(json!({"disposition": "dropped", "reason": " "})),
            vec!["dispositions['F-1']: a dropped finding needs a non-empty reason"]
        );
        assert_eq!(
            p(json!({"disposition": "follow-up", "link": "x"})),
            vec!["dispositions['F-1']: a follow-up needs a link, https://... or owner/repo#N, not 'x'"]
        );
    }
}
