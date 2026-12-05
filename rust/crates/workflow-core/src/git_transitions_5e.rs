//! The reconciliation-table and ledger-coverage functions of `workflow_state.py` that reach git
//! or the working tree, and the `--write-findings-record` command (port step 5e, third part:
//! 5 functions). Each function names its Python original and line (Workflow 2.29.18). The two
//! halves of the slice's lifecycle and claim code are in
//! [`crate::git_transitions_5e_lifecycle`] and [`crate::git_transitions_5e_claims`].
//!
//! The documents these functions read (the state, the registry, the mapping, the ledger-status
//! and WF8c evidence files, the plan) are agent-written files, so they stay decoded
//! `serde_json` values read through the `py_*` accessors: a wrong shape gives Python's exact
//! `AttributeError`, `KeyError` or `TypeError`, and Python's success where it succeeds (D-011).
//!
//! Typed parameters are listed in `docs/GIT_INVOCATION.md`, "Step 5e".

use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Map, Value};

use crate::constants::LEDGER_COVERAGE_WORK_ITEM_ID;
use crate::errors::{is_a, Attr};
use crate::git::GitRunner;
use crate::git_state::{hardened_run_text, read_json_at_commit_or_empty};
use crate::git_transitions as t;
use crate::git_transitions_5c as h;
use crate::git_transitions_5c_claims as c;
use crate::git_transitions_5e_lifecycle::{get_v, obj, sv};
use crate::pure_state::checkpoint::select_next_checkpoint;
use crate::pure_state::dispositions::{
    finding_dispositions_record_path, write_finding_dispositions_record,
};
use crate::pure_state::file_digests::{path_marker, state_file_digest};
use crate::pure_state::paths::{
    ledger_status_path_for_work_item, wf8c_evidence_path_for_work_item,
};
use crate::pure_state::reconciliation::{
    parse_reconciliation_table_text, parse_reconciliation_table_working_tree,
    reconciliation_evidence_by_item, ReconTable, DEFAULT_PLAN_PATH,
};
use crate::pyfmt::conv::PyInt;
use crate::pyfmt::dumps::{dumps_compact_sorted, dumps_indent2_sorted};
use crate::pyfmt::ops::{py_get, py_iter, py_key, py_sort_by_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::os::path_text;
use crate::pyfmt::{
    py_eq, py_repr_list, py_repr_str, py_repr_value, py_str_value, py_truthy, py_type_name,
};
use crate::temp::TempRoot;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

const STATE_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";

fn fail_report(detail: String) -> Value {
    obj(vec![
        ("status", sv("FAIL")),
        ("detail", sv(&detail)),
        ("failing_assertions", Value::Array(vec![sv(&detail)])),
    ])
}

fn report(failing: Vec<String>, pass_detail: String) -> Value {
    if failing.is_empty() {
        return obj(vec![
            ("status", sv("PASS")),
            ("detail", sv(&pass_detail)),
            ("failing_assertions", Value::Array(Vec::new())),
        ]);
    }
    obj(vec![
        ("status", sv("FAIL")),
        ("detail", sv(&failing.join("; "))),
        (
            "failing_assertions",
            Value::Array(failing.iter().map(|f| sv(f)).collect()),
        ),
    ])
}

fn is_int(v: &Value) -> bool {
    matches!(v, Value::Number(n) if !n.to_string().contains(['.', 'e', 'E'])) || v.is_boolean()
}

/// `parse_reconciliation_table(repo_root, commit, *, plan_path=...)` (workflow_state.py:12123):
/// `WORKFLOW_V2_PLAN.md`'s `### Reconciliation table` at the pinned commit, as
/// `{item: {status, owner, topic}}` in document order.
pub fn parse_reconciliation_table(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    plan_path: &str,
) -> R<ReconTable> {
    let text = hardened_run_text(git, &["show", &format!("{commit}:{plan_path}")], repo_root)?;
    Ok(parse_reconciliation_table_text(&text)?)
}

/// `parse_reconciliation_table(repo_root, commit)` with the default plan path.
pub fn parse_reconciliation_table_default(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
) -> R<ReconTable> {
    parse_reconciliation_table(git, repo_root, commit, DEFAULT_PLAN_PATH)
}

/// `_pre_flight_wfo_ledger_coverage(repo_root, work_item_id)` (workflow_state.py:12267): the
/// sorted item numbers the working tree's ledger evidence leaves undischarged (never raises for
/// an unresolved item; every one is reported). `python` starts the evidence driver.
pub fn pre_flight_wfo_ledger_coverage(
    git: &dyn GitRunner,
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    work_item_id: &Value,
) -> R<Vec<Value>> {
    let _ = git;
    let root = path_text(repo_root);
    let table = parse_reconciliation_table_working_tree(&root, DEFAULT_PLAN_PATH)?;
    let evidence = reconciliation_evidence_by_item(&root, work_item_id)?;
    let mut table: Vec<_> = table.into_iter().collect();
    table.sort_by(|a, b| a.0.cmp(&b.0));
    let mut unresolved = Vec::new();
    for (item, row) in table {
        if row.status == "SUPERSEDED" && row.owner == "none" {
            continue;
        }
        let item_value = item.to_value();
        let test_id = evidence.get(&item_value).filter(|s| !s.is_empty());
        let Some(test_id) = test_id else {
            unresolved.push(item_value);
            continue;
        };
        let (ok, _detail) = t::load_and_run_named_test(python, temp, repo_root, test_id)?;
        if !ok {
            unresolved.push(item_value);
        }
    }
    Ok(unresolved)
}

/// `_write_findings_record_cli(work_item_id)` (workflow_state.py:20570): the
/// `--write-findings-record` command run in `cwd`; `(exit code, stdout)`. The one file it may
/// write is the record; it takes no lock and commits nothing.
pub fn write_findings_record_cli(
    git: &dyn GitRunner,
    cwd: &Path,
    work_item_id: &Value,
) -> R<(i32, String)> {
    let mut repo_root: Option<std::path::PathBuf> = None;
    let mut record_before: Option<String> = None;
    let mut state_before: Option<Option<String>> = None;

    let attempt = (|| -> R<Vec<std::path::PathBuf>> {
        let (root, state) = c::acceptance_cli_context(git, cwd, work_item_id)?;
        repo_root = Some(root.clone());
        let record =
            crate::pyfmt::os::py_join(&root, &finding_dispositions_record_path(work_item_id));
        record_before = Some(path_marker(&record)?);
        state_before = Some(state_file_digest(&root)?);
        let item = py_subscript(
            py_subscript(&state, "work_items")?,
            &py_str_value(work_item_id),
        )?;
        let phase = get_v(item, "phase")?;
        if !matches!(&phase, Value::String(p) if p == "MILESTONE_COMPLETE") {
            return Err(Error::Workflow(
                crate::errors::WorkflowError::findings_record_preflight(
                    "work_item_not_complete",
                    format!(
                        "{} is at phase {}; the findings record is written on the completed \
                         state (MILESTONE_COMPLETE)",
                        py_str_value(work_item_id),
                        py_repr_value(&phase)
                    ),
                ),
            ));
        }
        Ok(write_finding_dispositions_record(
            &path_text(&root),
            &state,
            work_item_id,
        )?)
    })();
    match attempt {
        Ok(paths) => {
            let listed = Value::Array(paths.iter().map(|p| sv(&path_text(p))).collect());
            let body = dumps_indent2_sorted(&obj(vec![("paths", listed)]))?;
            Ok((0, format!("{body}\n")))
        }
        Err(e) => {
            let (name, message, code) = match &e {
                Error::Workflow(w) if w.class() == "_AcceptanceCliRefusal" => {
                    let name = match w.attr("name") {
                        Some(Attr::Str(s)) => s.clone(),
                        _ => w.class().to_owned(),
                    };
                    (name, w.message().to_owned(), None)
                }
                Error::Workflow(w) => {
                    let code = match w.attr("code") {
                        Some(Attr::Str(s)) => Some(s.clone()),
                        _ => None,
                    };
                    (w.class().to_owned(), w.message().to_owned(), code)
                }
                other => (other.class_name().to_owned(), other.message(), None),
            };
            let (mut record_changed, mut state_changed) = (false, false);
            if let Some(root) = &repo_root {
                let record = crate::pyfmt::os::py_join(
                    root,
                    &finding_dispositions_record_path(work_item_id),
                );
                record_changed = Some(path_marker(&record)?) != record_before;
                state_changed = Some(state_file_digest(root)?) != state_before;
            }
            let quote = |s: &str| -> R<String> { Ok(dumps_compact_sorted(&sv(s))?) };
            let mut body = String::from("{");
            if let Some(code) = &code {
                body.push_str(&format!("\"code\": {}, ", quote(code)?));
            }
            body.push_str(&format!(
                "\"error\": {}, \"message\": {}, \"record_changed\": {}, \"state_changed\": {}}}",
                quote(&name)?,
                quote(&message)?,
                if record_changed { "true" } else { "false" },
                if state_changed { "true" } else { "false" },
            ));
            Ok((1, format!("{body}\n")))
        }
    }
}

/// `key in evidence_ids`: the evidence ids hold ints (and the bools that equal them).
fn evidence_has(evidence_ids: &[(Value, String)], item: &Value) -> bool {
    let Ok(key) = py_key(item, Hashing::DictKey) else {
        return false;
    };
    evidence_ids
        .iter()
        .any(|(k, _)| py_key(k, Hashing::DictKey).ok().as_ref() == Some(&key))
}

/// `verify_checkpoint_reachability_conformance(repo_root, commit, work_item_id)`
/// (workflow_state.py:12341): item 355's checkpoint-reachability conformance at the pinned
/// commit, `{"status", "detail", "failing_assertions"}`.
pub fn verify_checkpoint_reachability_conformance(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    work_item_id: &Value,
) -> R<Value> {
    let mut failing: Vec<String> = Vec::new();
    let state = read_json_at_commit_or_empty(git, repo_root, commit, STATE_PATH)?;
    let empty = Value::Object(Map::new());
    let items = py_get(&state, "work_items")?.unwrap_or(&empty);
    py_get(items, "")?;
    py_key(work_item_id, Hashing::DictKey)?;
    let work_item = match work_item_id {
        Value::String(s) => py_get(items, s)?,
        _ => None,
    };
    let Some(work_item) = work_item.filter(|v| !v.is_null()) else {
        return Ok(fail_report(format!(
            "no work_items[{}] in WORKFLOW_STATE.json at {commit}",
            py_repr_value(work_item_id)
        )));
    };
    let registry_path = get_v(work_item, "registry_path")?;
    if !py_truthy(&registry_path) {
        return Ok(fail_report(format!(
            "work_items[{}] carries no registry_path at {commit}",
            py_repr_value(work_item_id)
        )));
    }
    let registry =
        read_json_at_commit_or_empty(git, repo_root, commit, &py_str_value(&registry_path))?;
    let registry_checkpoints = get_v(&registry, "checkpoints")?;
    if !py_truthy(&registry_checkpoints) {
        return Ok(fail_report(format!(
            "no registry checkpoints at {} at {commit}",
            py_repr_value(&registry_path)
        )));
    }
    let mut registry_ids: Vec<Value> = Vec::new();
    for e in py_iter(py_subscript(&registry, "checkpoints")?)? {
        let id = py_subscript(&e, "id")?.clone();
        py_key(&id, Hashing::SetElement)?;
        registry_ids.push(id);
    }
    let registry_keys: BTreeSet<String> = registry_ids
        .iter()
        .filter_map(|v| match v {
            Value::String(s) => Some(s.clone()),
            _ => None,
        })
        .collect();
    let mut complete_ids: BTreeSet<String> = BTreeSet::new();
    {
        let checkpoints = match py_get(work_item, "checkpoints")? {
            Some(v) => v.clone(),
            None => Value::Object(Map::new()),
        };
        let Value::Object(m) = &checkpoints else {
            return Err(Error::builtin(
                "AttributeError",
                format!(
                    "'{}' object has no attribute 'items'",
                    py_type_name(&checkpoints)
                ),
            ));
        };
        for (cid, entry) in m {
            if py_eq(&get_v(entry, "status")?, &sv("COMPLETE")) {
                complete_ids.insert(cid.clone());
            }
        }
    }

    let current_owner = match select_next_checkpoint(work_item, &registry) {
        Ok(v) => v,
        Err(e) if e.is_a("NoCheckpointReadyError") => {
            failing.push(format!(
                "clause (a): select_next_checkpoint(...) is blocked: {}",
                e.message()
            ));
            None
        }
        Err(e) => return Err(e.into()),
    };

    let table = parse_reconciliation_table_default(git, repo_root, commit)?;
    let evidence_ids =
        h::reconciliation_evidence_ids_at_commit(git, repo_root, commit, work_item_id)?;

    let mut open_owners: BTreeSet<String> = BTreeSet::new();
    for (item, row) in &table {
        if row.status != "IMPLEMENTED"
            && row.owner != "none"
            && !evidence_has(&evidence_ids, &item.to_value())
        {
            open_owners.insert(row.owner.clone());
        }
    }
    match &current_owner {
        None => {
            if !open_owners.is_empty() {
                failing.push(format!(
                    "clause (a): select_next_checkpoint(...) returned None (every registry \
                     checkpoint COMPLETE) but the table still assigns open work to {}",
                    py_repr_list(&open_owners.iter().cloned().collect::<Vec<_>>())
                ));
            }
        }
        Some(owner) => {
            let stale: Vec<String> = open_owners
                .iter()
                .filter(|o| !matches!(owner, Value::String(s) if s == *o))
                .cloned()
                .collect();
            if !stale.is_empty() {
                failing.push(format!(
                    "clause (a): table assigns open work to {}, but the live umbrella owner \
                     select_next_checkpoint(...) resolves to today is {}",
                    py_repr_list(&stale),
                    py_repr_value(owner)
                ));
            }
        }
    }

    let mut b1: Vec<Value> = Vec::new();
    for (item, row) in &table {
        if row.status != "IMPLEMENTED"
            && complete_ids.contains(&row.owner)
            && !evidence_has(&evidence_ids, &item.to_value())
        {
            b1.push(item.to_value());
        }
    }
    b1.sort_by_key(PyInt::from_value);
    if !b1.is_empty() {
        failing.push(format!(
            "clause (b1): items {} resolve to an already-COMPLETE owner",
            py_repr_value(&Value::Array(b1))
        ));
    }

    let mut b2: Vec<Value> = Vec::new();
    for (item, row) in &table {
        if row.status != "IMPLEMENTED"
            && row.status != "SUPERSEDED"
            && (row.owner == "none"
                || !registry_keys.contains(&row.owner)
                || complete_ids.contains(&row.owner))
            && !evidence_has(&evidence_ids, &item.to_value())
        {
            b2.push(item.to_value());
        }
    }
    b2.sort_by_key(PyInt::from_value);
    if !b2.is_empty() {
        failing.push(format!(
            "clause (b2): items {} name no real, reachable, non-COMPLETE owner",
            py_repr_value(&Value::Array(b2))
        ));
    }

    let upper = table
        .iter()
        .map(|(i, _)| i.to_value())
        .filter(|v| PyInt::from_value(v) != Some(PyInt::from_u64(166)))
        .max_by_key(PyInt::from_value)
        .unwrap_or_else(|| Value::from(166));
    match t::highest_missing_test_item(git, repo_root, commit, DEFAULT_PLAN_PATH) {
        Ok(highest) => {
            let upper_text = upper.to_string();
            if upper_text != highest {
                failing.push(format!(
                    "clause (c): reconciliation table's own upper bound is {upper}, but the \
                     'Missing tests' list's highest item is {highest}"
                ));
            }
        }
        Err(e) if is_a(e.class_name(), "ReconciliationTableParseError") => {
            failing.push(format!("clause (c): {}", e.message()));
        }
        Err(e) => return Err(e),
    }

    let mapping_path = get_v(work_item, "mapping_path")?;
    if let (true, Some(current_owner)) = (py_truthy(&mapping_path), &current_owner) {
        let mapping =
            read_json_at_commit_or_empty(git, repo_root, commit, &py_str_value(&mapping_path))?;
        let requirements = match py_get(&mapping, "requirements")? {
            Some(v) => v.clone(),
            None => Value::Object(Map::new()),
        };
        let wfr63 = match py_get(&requirements, "WFR-63")? {
            Some(v) => v.clone(),
            None => Value::Object(Map::new()),
        };
        let ids = match py_get(&wfr63, "checkpoint_ids")? {
            Some(v) => v.clone(),
            None => Value::Array(Vec::new()),
        };
        if py_truthy(&ids) {
            let mut all = true;
            for cid in py_iter(&ids)? {
                py_key(&cid, Hashing::SetElement)?;
                if !matches!(&cid, Value::String(s) if complete_ids.contains(s)) {
                    all = false;
                    break;
                }
            }
            if all {
                failing.push(format!(
                    "clause (d): WFR-63's checkpoint_ids {} names only already-COMPLETE \
                     checkpoints -- its still-open obligations (owed to {} per the \
                     reconciliation table) would be silently read as inherited from a \
                     checkpoint that never delivered them",
                    py_repr_value(&ids),
                    py_repr_value(current_owner)
                ));
            }
        }
    }
    Ok(report(
        failing,
        "checkpoint-reachability conformance holds".to_owned(),
    ))
}

/// `verify_wfo_ledger_coverage(repo_root, commit)` (workflow_state.py:12970):
/// `WFO-LEDGER-COVERAGE`'s bound conformance (`WFR-68` properties (i)-(iv)): is the ledger-status
/// file a total, injective, honest transcription of the reconciliation table at `commit`, with
/// every non-`SUPERSEDED`/`none` item's evidence re-executing green in a fresh pinned clone.
pub fn verify_wfo_ledger_coverage(
    git: &dyn GitRunner,
    python: &dyn GitRunner,
    temp: &dyn TempRoot,
    repo_root: &Path,
    commit: &str,
) -> R<Value> {
    let mut failing: Vec<String> = Vec::new();
    let table = match parse_reconciliation_table_default(git, repo_root, commit) {
        Ok(t) => t,
        Err(e) if is_a(e.class_name(), "ReconciliationTableParseError") => {
            return Ok(fail_report(format!(
                "reconciliation table unparseable at {commit}: {}",
                e.message()
            )));
        }
        Err(e) => return Err(e),
    };

    let ledger_path = ledger_status_path_for_work_item(&sv(LEDGER_COVERAGE_WORK_ITEM_ID))?;
    let ledger_text = path_text(&ledger_path);
    let ledger = match t::git_show_json_at_commit(git, repo_root, commit, &ledger_text) {
        Ok(v) => v,
        Err(e) if e.class_name() == "JSONDecodeError" => {
            return Ok(fail_report(format!(
                "{ledger_text} malformed at {commit}: {}",
                e.message()
            )));
        }
        Err(e) => return Err(e),
    };
    let entries = match &ledger {
        Some(l @ Value::Object(_)) => match py_get(l, "entries")? {
            Some(Value::Array(a)) => Some(a.clone()),
            _ => None,
        },
        _ => None,
    };
    let Some(entries) = entries else {
        return Ok(fail_report(format!(
            "{ledger_text} does not exist, or has no 'entries' list, at {commit}"
        )));
    };

    let companion_path = wf8c_evidence_path_for_work_item(&sv(LEDGER_COVERAGE_WORK_ITEM_ID))?;
    let companion_text = path_text(&companion_path);
    let companion = match t::git_show_json_at_commit(git, repo_root, commit, &companion_text) {
        Ok(v) => v,
        Err(e) if e.class_name() == "JSONDecodeError" => {
            return Ok(fail_report(format!(
                "{companion_text} malformed at {commit}: {}",
                e.message()
            )));
        }
        Err(e) => return Err(e),
    };
    let mut companion_evidence: Vec<(PyKey, String)> = Vec::new();
    if let Some(comp @ Value::Object(_)) = &companion {
        let none = Value::Array(Vec::new());
        for record in py_iter(py_get(comp, "entries")?.unwrap_or(&none))? {
            if !record.is_object() {
                continue;
            }
            let c_item = get_v(&record, "item")?;
            let c_ev = get_v(&record, "evidence")?;
            if let (true, Value::String(ev)) = (is_int(&c_item), &c_ev) {
                if !ev.is_empty() {
                    let key = py_key(&c_item, Hashing::DictKey)?;
                    if !companion_evidence.iter().any(|(k, _)| *k == key) {
                        companion_evidence.push((key, ev.clone()));
                    }
                }
            }
        }
    }

    // `occurrences` and `by_item`: keyed by int, the first object stored stays the key.
    let mut occurrences: Vec<(Value, PyKey, usize)> = Vec::new();
    let mut by_item: Vec<(PyKey, Value)> = Vec::new();
    for record in &entries {
        let item_ok = record.is_object() && is_int(&get_v(record, "item")?);
        if !item_ok {
            failing.push(format!(
                "ledger entry with no well-formed integer 'item': {}",
                py_repr_value(record)
            ));
            continue;
        }
        let item = py_subscript(record, "item")?.clone();
        let key = py_key(&item, Hashing::DictKey)?;
        match occurrences.iter_mut().find(|(_, k, _)| *k == key) {
            Some(slot) => slot.2 += 1,
            None => occurrences.push((item, key.clone(), 1)),
        }
        if !by_item.iter().any(|(k, _)| *k == key) {
            by_item.push((key, record.clone()));
        }
    }
    let sorted_occ = py_sort_by_key(
        occurrences
            .iter()
            .map(|(item, key, count)| (item.clone(), (key.clone(), *count)))
            .collect(),
    )?;
    for (item, (_, count)) in &sorted_occ {
        if *count > 1 {
            failing.push(format!(
                "item {}: {count} ledger entries name the same item (duplicate entry)",
                py_str_value(item)
            ));
        }
    }
    let table_keys: Vec<(Value, PyKey)> = table
        .iter()
        .map(|(i, _)| {
            let v = i.to_value();
            let k = py_key(&v, Hashing::SetElement).expect("an int is hashable");
            (v, k)
        })
        .collect();
    let ledger_keys: Vec<(Value, PyKey)> = occurrences
        .iter()
        .map(|(v, k, _)| (v.clone(), k.clone()))
        .collect();
    let mut omitted: Vec<(Value, ())> = table_keys
        .iter()
        .filter(|(_, k)| !ledger_keys.iter().any(|(_, lk)| lk == k))
        .map(|(v, _)| (v.clone(), ()))
        .collect();
    omitted = py_sort_by_key(omitted)?;
    for (item, _) in omitted {
        failing.push(format!(
            "item {}: in the reconciliation table but has no ledger entry (omission)",
            py_str_value(&item)
        ));
    }
    let mut extra: Vec<(Value, ())> = ledger_keys
        .iter()
        .filter(|(_, k)| !table_keys.iter().any(|(_, tk)| tk == k))
        .map(|(v, _)| (v.clone(), ()))
        .collect();
    extra = py_sort_by_key(extra)?;
    for (item, _) in extra {
        failing.push(format!(
            "item {}: ledger entry names no real reconciliation-table item",
            py_str_value(&item)
        ));
    }

    let mut sorted_table: Vec<_> = table.iter().collect();
    sorted_table.sort_by(|a, b| a.0.cmp(&b.0));
    for (item_int, table_row) in sorted_table {
        let item = item_int.to_value();
        let key = py_key(&item, Hashing::DictKey)?;
        let count = occurrences.iter().find(|(_, k, _)| *k == key).map(|o| o.2);
        if count != Some(1) {
            continue;
        }
        let entry = &by_item
            .iter()
            .find(|(k, _)| *k == key)
            .expect("one entry")
            .1;
        let entry_status = get_v(entry, "status")?;
        let entry_owner = get_v(entry, "owner_checkpoint")?;
        let item_text = py_str_value(&item);
        if !py_eq(&entry_status, &sv(&table_row.status))
            && !py_eq(&entry_status, &sv("IMPLEMENTED"))
        {
            failing.push(format!(
                "item {item_text}: ledger status {} diverges from the reconciliation table's {} \
                 -- the only permitted divergence is an evidenced move to IMPLEMENTED",
                py_repr_value(&entry_status),
                py_repr_str(&table_row.status)
            ));
            continue;
        }
        if !py_eq(&entry_owner, &sv(&table_row.owner)) {
            failing.push(format!(
                "item {item_text}: ledger owner_checkpoint {} disagrees with the reconciliation \
                 table's {}",
                py_repr_value(&entry_owner),
                py_repr_str(&table_row.owner)
            ));
            continue;
        }
        if py_eq(&entry_status, &sv("SUPERSEDED")) && py_eq(&entry_owner, &sv("none")) {
            continue;
        }
        let entry_evidence = get_v(entry, "evidence")?;
        let evidence: Option<String> = match &entry_evidence {
            Value::String(s) if !s.is_empty() => Some(s.clone()),
            _ => companion_evidence
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v.clone()),
        };
        let Some(evidence) = evidence.filter(|e| !e.is_empty()) else {
            failing.push(format!(
                "item {item_text}: {} with no evidence entry",
                py_str_value(&entry_status)
            ));
            continue;
        };
        let scratch = h::materialize_pinned_worktree_at_commit(git, temp, repo_root, commit)?;
        let ran = t::run_named_test_in_scratch(python, temp, &scratch, &evidence);
        crate::claims_io::remove_pinned_worktree(repo_root, &scratch);
        let (ok, detail) = ran?;
        if !ok {
            failing.push(format!(
                "item {item_text}: evidence {} does not re-execute green: {}",
                py_repr_str(&evidence),
                py_str_value(&detail)
            ));
        }
    }
    Ok(report(
        failing,
        format!(
            "all {} reconciliation-table items accounted for in {ledger_text}",
            table.len()
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::SystemGit;
    use crate::testdir::TestDir;
    use serde_json::json;

    #[test]
    fn a_report_joins_the_failures_or_passes() {
        let r = report(vec!["a".into(), "b".into()], "ok".into());
        assert_eq!(r["status"], "FAIL");
        assert_eq!(r["detail"], "a; b");
        assert_eq!(r["failing_assertions"], json!(["a", "b"]));
        let r = report(vec![], "ok".into());
        assert_eq!(
            r,
            json!({"status": "PASS", "detail": "ok", "failing_assertions": []})
        );
        let r = fail_report("why".into());
        assert_eq!(r["failing_assertions"], json!(["why"]));
    }

    #[test]
    fn an_integer_is_a_number_without_a_fraction_or_a_bool() {
        for v in [json!(1), json!(true), json!(false), json!(10u64.pow(19))] {
            assert!(is_int(&v), "{v}");
        }
        for v in [json!("1"), json!(null), json!([1]), json!({"a": 1})] {
            assert!(!is_int(&v), "{v}");
        }
    }

    #[test]
    fn the_evidence_ids_match_a_bool_and_the_int_it_equals() {
        let ids = vec![(json!(1), "t".to_owned()), (json!(7), "u".to_owned())];
        assert!(evidence_has(&ids, &json!(1)));
        assert!(evidence_has(&ids, &json!(true)));
        assert!(!evidence_has(&ids, &json!(2)));
        assert!(!evidence_has(&ids, &json!(["x"])));
    }

    fn state_repo(tag: &str, state: &str) -> TestDir {
        let dir = TestDir::new(tag);
        let ok = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(&dir)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        std::fs::create_dir_all(dir.join("docs/ai-workflow")).unwrap();
        std::fs::write(dir.join(STATE_PATH), state).unwrap();
        dir
    }

    #[test]
    fn the_findings_command_prints_one_json_line_for_a_refusal() {
        let dir = state_repo(
            "5e-findings-refusal",
            r#"{"work_items": {"w1": {"phase": "X"}}}"#,
        );
        let git = SystemGit::default();
        let (code, out) = write_findings_record_cli(&git, &dir, &json!("w9")).unwrap();
        assert_eq!(code, 1);
        assert_eq!(
            out,
            "{\"error\": \"UnknownWorkItem\", \"message\": \"w9\", \"record_changed\": false, \"state_changed\": false}\n"
        );
        let (_, out) = write_findings_record_cli(&git, &dir, &json!("w1")).unwrap();
        assert_eq!(
            out,
            "{\"code\": \"work_item_not_complete\", \"error\": \"FindingsRecordPreflightError\", \"message\": \"w1 is at phase 'X'; the findings record is written on the completed state (MILESTONE_COMPLETE)\", \"record_changed\": false, \"state_changed\": false}\n"
        );
    }

    #[test]
    fn the_findings_command_escapes_non_ascii_text_and_prints_no_paths_for_no_findings() {
        let dir = state_repo(
            "5e-findings-ascii",
            "{\"work_items\": {\"w\u{e9}\": {\"phase\": \"MILESTONE_COMPLETE\"}}}",
        );
        let git = SystemGit::default();
        let (code, out) = write_findings_record_cli(&git, &dir, &json!("w\u{e9}")).unwrap();
        assert_eq!((code, out.as_str()), (0, "{\n  \"paths\": []\n}\n"));
        let (code, out) = write_findings_record_cli(&git, &dir, &json!("w\u{1f600}")).unwrap();
        assert_eq!(code, 1);
        assert!(out.contains("\"message\": \"w\\ud83d\\ude00\""), "{out}");
    }
}
