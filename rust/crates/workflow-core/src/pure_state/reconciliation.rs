//! The plan's reconciliation table and the evidence files beside it: the markdown row parser,
//! the item ranges of a row, the status and owner resolution, the table text parser, and the
//! working-tree reads of the plan, the ledger-status file and the WF8c evidence file.
//!
//! Plain file reads only (`Path.read_text`, `is_file`); nothing here reaches git.

use std::collections::HashSet;
use std::path::Path;

use serde_json::{Map, Value};

use super::paths::{ledger_status_path_for_work_item, wf8c_evidence_path_for_work_item};
use super::raise;
use crate::constants::{
    _RECONCILIATION_STATUS_TOKENS, RECONCILIATION_TABLE_HEADER_ROW, RECONCILIATION_TABLE_HEADING,
};
use crate::errors::WorkflowError;
use crate::pyfmt::conv::{py_int_from_str, refuse_nul_path, PyInt};
use crate::pyfmt::ops::{py_get, py_iter, py_key, Hashing, PyKey};
use crate::pyfmt::os::{py_is_file, py_join, read_text, ReadTextFail};
use crate::pyfmt::{py_lower, py_repr_str, py_strip, splitlines};
use crate::pyjson::{loads, LoadsError};

/// The plan the table is read from (`parse_reconciliation_table`'s default `plan_path`).
pub const DEFAULT_PLAN_PATH: &str = "docs/ai-workflow/WORKFLOW_V2_PLAN.md";

/// The most items one parse of a table (one cell, or all the rows of a table text) builds: a cap
/// of 1,000,000 chosen by the port (D-007, `DIV-RECON-RANGE`). CPython builds the lists until
/// memory runs out; a debug build holds about 170 bytes per item, so this keeps the resident set
/// well under 1 GB where a larger cap could get the process killed instead of raising
/// `MemoryError`.
pub const MAX_RANGE_ITEMS: usize = 1_000_000;

/// One resolved row of the table: `{"status", "owner", "topic"}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconRow {
    pub status: String,
    pub owner: String,
    pub topic: String,
}

/// `dict[int, dict[str, str]]` of the table in insertion order (the keys are the item numbers
/// as `int`s, never negative).
pub type ReconTable = Vec<(PyInt, ReconRow)>;

fn parse_error(message: String) -> WorkflowError {
    raise("ReconciliationTableParseError", message)
}

/// `_split_markdown_table_row(line)` (line 11999): the cells of one `| a | b |` row, split on
/// `|` outside a backtick span, each stripped.
pub fn split_markdown_table_row(line: &str) -> Vec<String> {
    let mut body = py_strip(line);
    if let Some(rest) = body.strip_prefix('|') {
        body = rest;
    }
    if let Some(rest) = body.strip_suffix('|') {
        body = rest;
    }
    let mut cells = Vec::new();
    let mut buf = String::new();
    let mut in_code = false;
    for ch in body.chars() {
        if ch == '`' {
            in_code = !in_code;
            buf.push(ch);
        } else if ch == '|' && !in_code {
            cells.push(py_strip(&buf).to_string());
            buf.clear();
        } else {
            buf.push(ch);
        }
    }
    cells.push(py_strip(&buf).to_string());
    cells
}

/// Whether `end - start` is above `sys.maxsize` (2**63 - 1), for `start < end`.
fn range_len_exceeds_ssize(start: &PyInt, end: &PyInt) -> bool {
    end.diff_u128(start).is_none_or(|d| d > i64::MAX as u128)
}

/// `_expand_reconciliation_items_cell(cell)` (line 12025): the item numbers an `Items` cell names
/// (`'229-230, 233-241'`, `'166 (prose)'`); `ValueError` from `int()` for any other part.
pub fn expand_reconciliation_items_cell(cell: &str) -> Result<Vec<PyInt>, WorkflowError> {
    expand_with_budget(cell, &mut MAX_RANGE_ITEMS.clone())
}

/// The cell's items, each one taken from `budget` (the items this parse may still build).
fn expand_with_budget(cell: &str, budget: &mut usize) -> Result<Vec<PyInt>, WorkflowError> {
    let cell = py_strip(cell.split('(').next().unwrap_or(""));
    let mut items = Vec::new();
    for part in cell.split(',') {
        let part = py_strip(part);
        if part.is_empty() {
            continue;
        }
        if let Some((lo, hi)) = part.split_once('-') {
            let lo = py_int_from_str(py_strip(lo))?;
            let hi = py_int_from_str(py_strip(hi))?;
            let end = hi.plus_one();
            // `list.extend(range(lo, end))` asks the range for its length first
            if end > lo && range_len_exceeds_ssize(&lo, &end) {
                return Err(WorkflowError::builtin(
                    "OverflowError",
                    "Python int too large to convert to C ssize_t",
                ));
            }
            let mut cur = lo;
            while cur < end {
                if *budget == 0 {
                    return Err(WorkflowError::builtin("MemoryError", ""));
                }
                *budget -= 1;
                let next = cur.plus_one();
                items.push(cur);
                cur = next;
            }
        } else {
            let item = py_int_from_str(part)?;
            if *budget == 0 {
                return Err(WorkflowError::builtin("MemoryError", ""));
            }
            *budget -= 1;
            items.push(item);
        }
    }
    Ok(items)
}

/// `_resolve_reconciliation_status(status_cell)` (line 12044): the first all-caps token of the
/// cell, bold markup removed, which must be one of `IMPLEMENTED`, `ABSENT`, `PARTIAL`,
/// `SUPERSEDED`.
pub fn resolve_reconciliation_status(status_cell: &str) -> Result<String, WorkflowError> {
    let plain = status_cell.replace('*', "");
    let start = plain.find(|c: char| c.is_ascii_uppercase());
    let token: &str = match start {
        Some(i) => {
            let rest = &plain[i..];
            let end = rest
                .find(|c: char| !c.is_ascii_uppercase())
                .unwrap_or(rest.len());
            &rest[..end]
        }
        None => "",
    };
    if token.is_empty() || !_RECONCILIATION_STATUS_TOKENS.contains(&token) {
        return Err(parse_error(format!(
            "unrecognized reconciliation-table status cell: {}",
            py_repr_str(status_cell)
        )));
    }
    Ok(token.to_string())
}

/// `_resolve_reconciliation_owner(status, owner_cell)` (line 12057): `none` for a `SUPERSEDED`
/// row, `WF8c` for a `PARTIAL` row (which must name it), otherwise whichever of `WF8b` / `WF8c`
/// the cell names first, or `none` for a cell that starts with that word.
pub fn resolve_reconciliation_owner(
    status: &str,
    owner_cell: &str,
) -> Result<String, WorkflowError> {
    if status == "SUPERSEDED" {
        return Ok("none".to_string());
    }
    if status == "PARTIAL" {
        if !owner_cell.contains("WF8c") {
            return Err(parse_error(format!(
                "PARTIAL row's owner cell names no WF8c remaining-work owner: {}",
                py_repr_str(owner_cell)
            )));
        }
        return Ok("WF8c".to_string());
    }
    let first = ["WF8b", "WF8c"]
        .iter()
        .filter_map(|t| owner_cell.find(t).map(|i| (i, *t)))
        .min();
    if let Some((_, token)) = first {
        return Ok(token.to_string());
    }
    if py_lower(py_strip(owner_cell)).starts_with("none") {
        return Ok("none".to_string());
    }
    Err(parse_error(format!(
        "cannot resolve owner from reconciliation-table cell: {}",
        py_repr_str(owner_cell)
    )))
}

/// `_parse_reconciliation_table_text(text)` (line 12085): the table under the
/// `### Reconciliation table` heading as `{item: {"status", "owner", "topic"}}`.
pub fn parse_reconciliation_table_text(text: &str) -> Result<ReconTable, WorkflowError> {
    let lines = splitlines(text, false);
    let Some(heading_idx) = lines
        .iter()
        .position(|l| py_strip(l) == RECONCILIATION_TABLE_HEADING)
    else {
        return Err(parse_error(format!(
            "no {} heading found",
            py_repr_str(RECONCILIATION_TABLE_HEADING)
        )));
    };
    let Some(header_idx) =
        (heading_idx..lines.len()).find(|&i| py_strip(lines[i]) == RECONCILIATION_TABLE_HEADER_ROW)
    else {
        return Err(parse_error(
            "no reconciliation table header row found after the heading".to_string(),
        ));
    };
    let mut result: ReconTable = Vec::new();
    let mut seen: HashSet<PyInt> = HashSet::new();
    let mut budget = MAX_RANGE_ITEMS;
    for line in lines.iter().skip(header_idx + 2) {
        if !line.starts_with('|') {
            break;
        }
        let cells = split_markdown_table_row(line);
        if cells.len() < 4 {
            return Err(parse_error(format!(
                "malformed reconciliation table row: {}",
                py_repr_str(line)
            )));
        }
        let status = resolve_reconciliation_status(&cells[2])?;
        let owner = resolve_reconciliation_owner(&status, &cells[3])?;
        for item in expand_with_budget(&cells[0], &mut budget)? {
            if !seen.insert(item.clone()) {
                return Err(parse_error(format!(
                    "item {} appears in more than one reconciliation table row",
                    item.digits
                )));
            }
            result.push((
                item,
                ReconRow {
                    status: status.clone(),
                    owner: owner.clone(),
                    topic: cells[1].clone(),
                },
            ));
        }
    }
    if result.is_empty() {
        return Err(parse_error(
            "reconciliation table parsed to zero rows".to_string(),
        ));
    }
    Ok(result)
}

/// The exception of a failed `Path.read_text()`.
fn read_text_error(path: &Path, fail: ReadTextFail) -> WorkflowError {
    match fail {
        ReadTextFail::Os(f) => f.exception(path),
        ReadTextFail::Decode(e) => WorkflowError::builtin("UnicodeDecodeError", e.to_string()),
    }
}

/// `_parse_reconciliation_table_working_tree(repo_root, plan_path=...)` (line 12140): the same
/// parse, of the plan file read off the working tree (`Path.read_text`).
pub fn parse_reconciliation_table_working_tree(
    repo_root: &str,
    plan_path: &str,
) -> Result<ReconTable, WorkflowError> {
    let full = py_join(Path::new(repo_root), Path::new(plan_path));
    refuse_nul_path(&full, None)?;
    let text = read_text(&full).map_err(|f| read_text_error(&full, f))?;
    parse_reconciliation_table_text(&text)
}

/// `_read_json_from_working_tree(repo_root, rel_path)` (line 12174): the JSON file's value, `{}`
/// for a missing file (`is_file()` false) or one that is not valid JSON. Any other failure (an
/// unreadable file, bytes that are not UTF-8, an integer over the digit limit) is raised.
pub fn read_json_from_working_tree(
    repo_root: &str,
    rel_path: &Path,
) -> Result<Value, WorkflowError> {
    let full = py_join(Path::new(repo_root), rel_path);
    if !py_is_file(&full) {
        return Ok(Value::Object(Map::new()));
    }
    let text = read_text(&full).map_err(|f| read_text_error(&full, f))?;
    match loads(&text) {
        Ok(v) => Ok(v),
        Err(LoadsError::Decode(_)) => Ok(Value::Object(Map::new())),
        // the digit-limit `ValueError`, or the marked refusal of the domain
        Err(other) => Err(WorkflowError::from_loads_error(&other)),
    }
}

/// `{item: evidence_test_id}` (`dict[int, str]`) in insertion order. A key stays the first
/// object that was stored (`True` and `1` are one key).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct EvidenceByItem {
    pub entries: Vec<(Value, String)>,
}

impl EvidenceByItem {
    fn position(&self, key: &PyKey) -> Option<usize> {
        self.entries
            .iter()
            .position(|(k, _)| py_key(k, Hashing::DictKey).ok().as_ref() == Some(key))
    }

    /// `evidence.get(item)`.
    pub fn get(&self, item: &Value) -> Option<&str> {
        let key = py_key(item, Hashing::DictKey).ok()?;
        self.position(&key).map(|i| self.entries[i].1.as_str())
    }

    fn set(&mut self, item: &Value, evidence: &str) {
        let key = py_key(item, Hashing::DictKey).expect("an int is hashable");
        match self.position(&key) {
            Some(i) => self.entries[i].1 = evidence.to_string(),
            None => self.entries.push((item.clone(), evidence.to_string())),
        }
    }
}

fn collect_evidence(
    evidence: &mut EvidenceByItem,
    document: &Value,
    only_new: bool,
) -> Result<(), WorkflowError> {
    let empty = Value::Array(Vec::new());
    let records = py_iter(py_get(document, "entries")?.unwrap_or(&empty))?;
    for record in &records {
        let item = py_get(record, "item")?.unwrap_or(&Value::Null);
        let ev = py_get(record, "evidence")?.unwrap_or(&Value::Null);
        let is_int = matches!(item, Value::Number(_) | Value::Bool(_));
        if let Value::String(text) = ev {
            if is_int && !text.is_empty() {
                if only_new {
                    let key = py_key(item, Hashing::DictKey)?;
                    if evidence.position(&key).is_some() {
                        continue;
                    }
                }
                evidence.set(item, text);
            }
        }
    }
    Ok(())
}

/// `_reconciliation_evidence_by_item(repo_root, work_item_id)` (line 12188): the `evidence` of
/// each ledger-status entry, completed by the WF8c evidence file for the items the ledger left
/// without one, both read off the working tree.
pub fn reconciliation_evidence_by_item(
    repo_root: &str,
    work_item_id: &Value,
) -> Result<EvidenceByItem, WorkflowError> {
    let mut evidence = EvidenceByItem::default();
    let ledger =
        read_json_from_working_tree(repo_root, &ledger_status_path_for_work_item(work_item_id)?)?;
    collect_evidence(&mut evidence, &ledger, false)?;
    let companion =
        read_json_from_working_tree(repo_root, &wf8c_evidence_path_for_work_item(work_item_id)?)?;
    collect_evidence(&mut evidence, &companion, true)?;
    Ok(evidence)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(line: &str) -> Vec<String> {
        split_markdown_table_row(line)
    }

    #[test]
    fn rows_split_outside_code_spans() {
        assert_eq!(cells("| a | `b|c` | d |"), vec!["a", "`b|c`", "d"]);
        assert_eq!(cells("a|b"), vec!["a", "b"]);
        assert_eq!(cells("||"), vec![""]);
        assert_eq!(cells("| `x | y |"), vec!["`x | y"]);
    }

    fn items(cell: &str) -> Result<Vec<String>, String> {
        expand_reconciliation_items_cell(cell)
            .map(|v| v.into_iter().map(|i| i.digits).collect())
            .map_err(|e| e.frame_text())
    }

    #[test]
    fn item_cells() {
        assert_eq!(
            items("229-231, 233"),
            Ok(vec!["229", "230", "231", "233"]
                .into_iter()
                .map(String::from)
                .collect())
        );
        assert_eq!(items("166 (pre-167, outside)"), Ok(vec!["166".to_string()]));
        assert_eq!(items("5-3"), Ok(vec![]));
        assert_eq!(items(" , "), Ok(vec![]));
        assert_eq!(
            items("a-b"),
            Err("ValueError: invalid literal for int() with base 10: 'a'".to_string())
        );
        assert_eq!(
            items("1-2-3"),
            Err("ValueError: invalid literal for int() with base 10: '2-3'".to_string())
        );
        assert_eq!(items("\u{663}-\u{665}").unwrap().len(), 3);
    }

    #[test]
    fn counts_above_ssize_are_an_overflow_error() {
        for cell in [
            "1-9223372036854775808",
            "1-99999999999999999999",
            "0-9223372036854775807",
        ] {
            assert_eq!(
                expand_with_budget(cell, &mut 10).unwrap_err().frame_text(),
                "OverflowError: Python int too large to convert to C ssize_t",
                "{cell}"
            );
        }
        // the largest count CPython accepts is above the cap here: a MemoryError
        assert_eq!(
            expand_with_budget("1-9223372036854775807", &mut 10)
                .unwrap_err()
                .frame_text(),
            "MemoryError: "
        );
    }

    #[test]
    fn range_cap_is_a_memory_error() {
        assert_eq!(
            expand_with_budget("1-11", &mut 10)
                .unwrap_err()
                .frame_text(),
            "MemoryError: "
        );
        assert_eq!(expand_with_budget("1-10", &mut 10).unwrap().len(), 10);
    }

    #[test]
    fn the_cap_is_cumulative_over_a_table() {
        let mut budget = 10;
        assert_eq!(expand_with_budget("1-6", &mut budget).unwrap().len(), 6);
        assert_eq!(
            expand_with_budget("10-14", &mut budget)
                .unwrap_err()
                .frame_text(),
            "MemoryError: "
        );
        let row = |n: usize| format!("| {n}-{} | t | IMPLEMENTED | WF8b | e |\n", n + 600_000);
        let text = format!(
            "### Reconciliation table\n\n{}\n|---|---|---|---|---|\n{}{}",
            crate::constants::RECONCILIATION_TABLE_HEADER_ROW,
            row(1),
            row(700_000)
        );
        assert_eq!(
            parse_reconciliation_table_text(&text)
                .unwrap_err()
                .frame_text(),
            "MemoryError: "
        );
    }

    #[test]
    fn statuses_and_owners() {
        assert_eq!(
            resolve_reconciliation_status("**IMPLEMENTED** (x)").unwrap(),
            "IMPLEMENTED"
        );
        assert!(resolve_reconciliation_status("implemented").is_err());
        assert!(resolve_reconciliation_status("DONE").is_err());
        assert_eq!(
            resolve_reconciliation_owner("SUPERSEDED", "x").unwrap(),
            "none"
        );
        assert_eq!(
            resolve_reconciliation_owner("PARTIAL", "WF8b; WF8c rest").unwrap(),
            "WF8c"
        );
        assert!(resolve_reconciliation_owner("PARTIAL", "WF8b").is_err());
        assert_eq!(
            resolve_reconciliation_owner("IMPLEMENTED", "WF8c (reassigned from WF8b)").unwrap(),
            "WF8c"
        );
        assert_eq!(
            resolve_reconciliation_owner("ABSENT", "  None yet").unwrap(),
            "none"
        );
        assert!(resolve_reconciliation_owner("ABSENT", "someone").is_err());
    }

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("wf-recon-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("docs/ai-workflow/registry")).unwrap();
        dir
    }

    #[test]
    fn evidence_files_merge_with_the_ledger_winning() {
        let dir = scratch("evidence");
        let reg = dir.join("docs/ai-workflow/registry");
        std::fs::write(
            reg.join("w-ledger-status.json"),
            r#"{"entries": [{"item": 1, "evidence": "L1"}, {"item": 2, "evidence": ""}, {"item": true, "evidence": "T"}]}"#,
        )
        .unwrap();
        std::fs::write(
            reg.join("w-wf8c-evidence.json"),
            r#"{"entries": [{"item": 1, "evidence": "C1"}, {"item": 2, "evidence": "C2"}, {"item": 3, "evidence": "C3"}]}"#,
        )
        .unwrap();
        let ev = reconciliation_evidence_by_item(dir.to_str().unwrap(), &serde_json::json!("w"))
            .unwrap();
        // `True` replaced the value of key `1`, which stays the first object stored (`1`)
        assert_eq!(ev.get(&serde_json::json!(1)), Some("T"));
        assert_eq!(ev.get(&serde_json::json!(2)), Some("C2"));
        assert_eq!(ev.get(&serde_json::json!(3)), Some("C3"));
        assert_eq!(ev.entries[0].0, serde_json::json!(1));
        // a missing or invalid file is "no evidence"
        std::fs::write(reg.join("w-ledger-status.json"), "{").unwrap();
        std::fs::remove_file(reg.join("w-wf8c-evidence.json")).unwrap();
        assert!(
            reconciliation_evidence_by_item(dir.to_str().unwrap(), &serde_json::json!("w"))
                .unwrap()
                .entries
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn table_text() {
        let text = "intro\n### Reconciliation table\n\n| Items | Topic | Status | Owner | Evidence / rationale |\n|---|---|---|---|---|\n| 1-2 | t | IMPLEMENTED | WF8b | e |\n| 3 | u | SUPERSEDED | x | e |\n\nafter\n";
        let table = parse_reconciliation_table_text(text).unwrap();
        assert_eq!(table.len(), 3);
        assert_eq!(table[2].1.owner, "none");
        assert_eq!(
            parse_reconciliation_table_text("x")
                .unwrap_err()
                .frame_text(),
            "ReconciliationTableParseError: no '### Reconciliation table' heading found"
        );
    }

    #[test]
    fn a_refusal_of_the_domain_is_raised_marked_and_python_errors_are_not() {
        let dir = scratch("domain");
        let rel = Path::new("docs/ai-workflow/registry/x.json");
        let root = dir.to_str().unwrap();
        let deep = format!("{}0{}", "[".repeat(1001), "]".repeat(1001));
        for text in [r#"{"x": 1.5}"#, r#"{"x": "\ud800"}"#, deep.as_str()] {
            std::fs::write(dir.join(rel), text).unwrap();
            let e = read_json_from_working_tree(root, rel).expect_err(text);
            assert_eq!(e.class(), "ValueError");
            assert!(e.is_domain_refusal(), "{text}");
        }
        // the digit limit is Python's own `ValueError`: raised, never marked
        std::fs::write(dir.join(rel), "1".repeat(4301)).unwrap();
        let e = read_json_from_working_tree(root, rel).unwrap_err();
        assert_eq!(e.class(), "ValueError");
        assert!(!e.is_domain_refusal());
        // a syntax error is `{}`
        std::fs::write(dir.join(rel), "{bad").unwrap();
        assert_eq!(
            read_json_from_working_tree(root, rel).unwrap(),
            serde_json::json!({})
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
