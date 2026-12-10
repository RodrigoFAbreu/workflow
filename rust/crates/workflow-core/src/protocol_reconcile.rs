//! Slice P6 of workflow_protocol.py. Reconcile compares a decision with the live state and
//! evaluates the full next-action catalogue again. It does not write state or configuration.

use std::path::Path;

use serde_json::{json, Map, Value};

use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint_io::assert_bundle_not_rejected;
use crate::gate_policy::GatePolicy;
use crate::protocol_catalogue::AUTOMATIC_EMISSIONS;
use crate::protocol_constants as k;
use crate::protocol_helpers::{
    basis, invalid_request, is_hex, is_workflow_error, state_identity, ProtocolError, Raised,
};
use crate::protocol_lookup::{edge_is_legal, edge_set, render_action, row_covers, row_meta};
use crate::protocol_next::{decide, NextActionEnv};
use crate::protocol_verify::{
    is_check_refusal, prove_checkpoint_completions, read_state_and_config, refusal_detail,
};
use crate::pure_state::review_bundles::{
    plan_review_publication_status, ReviewIo, WorktreeContent,
};
use crate::pure_state::validate_state::validate_state;
use crate::pyfmt::ops::{py_get, py_gt, py_in, py_items, py_key, py_subscript, Hashing};
use crate::pyfmt::os::{read_text, ReadTextFail};
use crate::pyfmt::{
    py_eq, py_path_str, py_repr_str, py_repr_value, py_str_value, py_truthy, py_type_name,
};
use crate::pyjson::loads;

fn get<'a>(value: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    Ok(py_get(value, key)?.unwrap_or(&Value::Null))
}

fn or<'a>(value: &'a Value, default: &'a Value) -> &'a Value {
    if py_truthy(value) {
        value
    } else {
        default
    }
}

fn member(value: &Value, set: &[&str]) -> Result<bool, WorkflowError> {
    py_key(value, Hashing::SetElement)?;
    Ok(value.as_str().is_some_and(|s| set.contains(&s)))
}

fn request(message: impl Into<String>) -> Raised {
    ProtocolError::new("invalid_request", message, None).into()
}

/// Read a plain decision or a next-action envelope. The path is relative to the process cwd.
pub fn read_decision(path: &str) -> Result<Value, Raised> {
    let normalized = py_path_str(path);
    let file = Path::new(&normalized);
    let read_error = |message| {
        request(format!(
            "cannot read the decision file {}: {message}",
            py_repr_str(path)
        ))
    };
    let text = read_text(file).map_err(|error| {
        read_error(match error {
            ReadTextFail::Os(e) => e.exception(file).message().to_owned(),
            ReadTextFail::Decode(e) => e.to_string(),
        })
    })?;
    let mut decision = loads(&text).map_err(|e| read_error(e.to_string()))?;
    if decision.get("operation").and_then(Value::as_str) == Some("next-action") {
        if let Some(result) = decision.get_mut("result") {
            decision = result.take();
        }
    }
    if !decision.is_object() {
        return Err(invalid_request("it is not a JSON object").into());
    }
    Ok(decision)
}

/// Validate the decision and return its work item id (None for plan.start).
pub fn validate_decision(decision: &Value) -> Result<Option<&str>, Raised> {
    let disposition = get(decision, "disposition")?;
    if !matches!(disposition.as_str(), Some("automatic" | "validation")) {
        return Err(request(format!(
            "reconcile accepts an automatic or validation decision only, not {}: a gate is resolved outside the run, and the orchestrator then calls next-action again",
            py_repr_value(disposition)
        )));
    }
    let action = get(decision, "action")?;
    let id = action.get("id").unwrap_or(&Value::Null);
    let automatic = if action.is_object() {
        match edge_set(id) {
            Ok(_) => true,
            Err(e) if e.class() == "KeyError" => false,
            Err(e) => return Err(e.into()),
        }
    } else {
        false
    };
    if !automatic {
        let rejected = if action.is_object() { id } else { action };
        return Err(invalid_request(&format!(
            "its action {} is not an automatic action",
            py_repr_value(rejected)
        ))
        .into());
    }
    let snapshot = get(decision, "snapshot")?;
    if !snapshot.is_object() {
        return Err(invalid_request("it carries no snapshot").into());
    }
    let row_id = get(decision, "row")?;
    let decision_basis = get(decision, "basis")?;
    if id.as_str() == Some("plan.start") {
        if !decision_basis.is_null() {
            return Err(invalid_request("a plan.start decision carries no basis").into());
        }
        let ids = get(snapshot, "work_item_ids")?;
        let sorted_unique = ids.as_array().is_some_and(|ids| {
            ids.iter().all(Value::is_string)
                && ids
                    .windows(2)
                    .all(|pair| pair[0].as_str() < pair[1].as_str())
        });
        if !sorted_unique {
            return Err(invalid_request(
                "a plan.start snapshot names the sorted work_item_ids at decision time",
            )
            .into());
        }
        if !py_eq(action, &render_action(id, &Value::Null, &Value::Null)?) {
            return Err(
                invalid_request("its plan.start action differs from the catalogue's").into(),
            );
        }
        if !row_id.is_null() && row_id.as_str() != Some("1") {
            return Err(invalid_request(&format!(
                "plan.start is emitted by row 1 only, not row {}",
                py_repr_value(row_id)
            ))
            .into());
        }
        return Ok(None);
    }

    if !decision_basis.is_object() {
        return Err(invalid_request("it carries no basis").into());
    }
    let work_item = get(decision_basis, "work_item_id")?;
    let phase = get(decision_basis, "phase")?;
    if !work_item.is_string() || !is_hex(get(decision_basis, "state_identity")?, &Value::from(64)) {
        return Err(invalid_request("its basis names no work item or state identity").into());
    }
    if !get(decision_basis, "checkpoints")?.is_object() {
        return Err(invalid_request("its basis carries no checkpoints").into());
    }
    if !member(phase, c::KNOWN_PHASES)? || !py_eq(get(snapshot, "phase")?, phase) {
        return Err(
            invalid_request("its basis and snapshot do not name the same known phase").into(),
        );
    }
    let version = get(snapshot, "governing_workflow_version")?;
    // Membership hashes the tuple, including the version, before comparing any entries.
    if py_key(version, Hashing::SetElement).is_err() {
        return Err(WorkflowError::builtin(
            "TypeError",
            format!(
                "cannot use 'tuple' as a set element (unhashable type: '{}')",
                py_type_name(version)
            ),
        )
        .into());
    }
    let action_id = id.as_str().expect("an EDGES key is a string");
    let phase_text = phase.as_str().expect("a known phase is a string");
    if !version
        .as_str()
        .is_some_and(|v| AUTOMATIC_EMISSIONS.contains(&(action_id, phase_text, v)))
    {
        return Err(invalid_request(&format!(
            "no automatic row emits {action_id} at ({phase_text}, {})",
            py_repr_value(version)
        ))
        .into());
    }
    if !row_id.is_null() {
        let emits = match row_meta(row_id) {
            Ok(row) => {
                row.action_id == Some(action_id)
                    && Some(row.disposition) == disposition.as_str()
                    && row_covers(row, phase, version)?
            }
            Err(e) if e.class() == "KeyError" => false,
            Err(e) => return Err(e.into()),
        };
        if !emits {
            return Err(invalid_request(&format!(
                "row {} does not emit {action_id} at ({phase_text}, {})",
                py_repr_value(row_id),
                py_repr_value(version)
            ))
            .into());
        }
    }
    let empty = json!({});
    let extras = Value::Object(
        py_items(or(get(action, "arguments")?, &empty))?
            .into_iter()
            .filter(|(key, _)| key.as_str() != "work_item_id")
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    );
    if !py_eq(action, &render_action(id, work_item, &extras)?) {
        return Err(invalid_request(&format!(
            "its {action_id} action differs from the catalogue's rendering for {}",
            py_str_value(work_item)
        ))
        .into());
    }
    Ok(work_item.as_str())
}

fn same_phase_proof(
    proof: &Value,
    decision: &Value,
    work_item: &Value,
    completed: &Value,
) -> Result<bool, WorkflowError> {
    let snapshot = py_subscript(decision, "snapshot")?;
    match proof.as_str() {
        Some("plan_revision_advanced") => {
            let before = get(snapshot, "plan_revision")?;
            let after = get(work_item, "plan_revision")?;
            Ok(
                get(work_item, "governing_workflow_version")?.as_str() == Some("1")
                    && (after.is_number() || after.is_boolean())
                    && (before.is_number() || before.is_boolean())
                    && py_gt(after, before)?,
            )
        }
        Some("checkpoint_completed") => Ok(py_truthy(completed)
            && py_in(get(work_item, "last_completed_checkpoint_id")?, completed)?),
        Some("implementation_revision_advanced") => {
            let zero = Value::from(0);
            let before = or(get(snapshot, "implementation_revision")?, &zero);
            let after = or(get(work_item, "implementation_revision")?, &zero);
            py_gt(after, before)
        }
        _ => Ok(false),
    }
}

fn reconcile_result(
    class: &str,
    from: Value,
    to: Value,
    evidence: Value,
    invalid_reasons: Vec<Value>,
    basis: Value,
    next: Value,
) -> Value {
    json!({"class": class, "from": from, "to": to, "evidence": evidence, "invalid_reasons": invalid_reasons, "basis": basis, "next": next})
}

fn reason(code: &str, text: impl Into<String>) -> Value {
    json!({"code": code, "text": text.into()})
}

fn evidence(completed: &Value, started: &Value, stage: &Value) -> Value {
    json!({"completed_checkpoints": completed, "started_checkpoints": started, "recorded_stage": stage})
}

fn empty_result(class: &str, reasons: Vec<Value>, next: Value) -> Value {
    let empty = Value::Array(Vec::new());
    reconcile_result(
        class,
        Value::Null,
        Value::Null,
        evidence(&empty, &empty, &Value::Null),
        reasons,
        Value::Null,
        next,
    )
}

fn checkpoint_delta(
    checkpoints: &Value,
    before: &Value,
    status: &str,
) -> Result<Value, WorkflowError> {
    let mut ids = Vec::new();
    for (id, entry) in py_items(checkpoints)? {
        if get(entry, "status")?.as_str() == Some(status)
            && get(before, id)?.as_str() != Some(status)
        {
            ids.push(id.as_str());
        }
    }
    ids.sort_unstable();
    Ok(json!(ids))
}

fn classify(
    action_id: &str,
    allowed: &[&str],
    invalid_reasons: &mut Vec<Value>,
    disposition: &Value,
    made_progress: impl FnOnce() -> Result<bool, WorkflowError>,
) -> Result<&'static str, WorkflowError> {
    if !invalid_reasons.is_empty() {
        return Ok("invalid");
    }
    let class = if matches!(disposition.as_str(), Some("human_gate" | "external_gate")) {
        "gate_reached"
    } else if made_progress()? {
        "progress"
    } else {
        "no_progress"
    };
    if !allowed.contains(&class) {
        invalid_reasons.push(reason(
            "result_not_allowed",
            format!("{class} is not among {action_id}'s allowed_results"),
        ));
        return Ok("invalid");
    }
    Ok(class)
}

/// Compare the decision with the live state, then evaluate the next decision with the P5 engine.
pub fn reconcile(
    env: NextActionEnv<'_>,
    repo_root: &Path,
    decision: &Value,
    work_item_id: &Value,
) -> Result<Value, Raised> {
    let decided_item = validate_decision(decision)?;
    if let Some(decided) = decided_item {
        if !work_item_id.is_null() && work_item_id.as_str() != Some(decided) {
            return Err(request(format!(
                "the decision is for {}, not --work-item {}",
                py_repr_str(decided),
                py_repr_value(work_item_id)
            )));
        }
    }
    let id = &decision["action"]["id"];
    let action_id = id.as_str().expect("a validated action id is a string");
    let (state, _) = read_state_and_config(repo_root)?;
    if let Err(e) = validate_state(&state, None, None, env.git, &GatePolicy { git: env.git }) {
        if !is_workflow_error(&e) {
            return Err(e.into());
        }
        return Ok(empty_result(
            "invalid",
            vec![reason(
                "state_invalid",
                format!("{}: {}", e.class_name(), e.message()),
            )],
            Value::Null,
        ));
    }
    let empty = Value::Object(Map::new());
    let work_items = or(get(&state, "work_items")?, &empty);
    let items = work_items
        .as_object()
        .expect("validate_state checked work_items");
    let (item_id, source, before_checkpoints) = if let Some(item_id) = decided_item {
        if !items.contains_key(item_id) {
            return Err(request(format!(
                "the decision is for {}, which is not a work item here",
                py_repr_str(item_id)
            )));
        }
        let old_basis = &decision["basis"];
        let source =
            json!({"phase": old_basis["phase"], "state_identity": old_basis["state_identity"]});
        (item_id, source, &old_basis["checkpoints"])
    } else {
        let prior_ids = &decision["snapshot"]["work_item_ids"];
        let mut new_ids: Vec<&str> = items
            .keys()
            .map(String::as_str)
            .filter(|id| {
                !prior_ids
                    .as_array()
                    .expect("validated snapshot ids")
                    .iter()
                    .any(|v| v.as_str() == Some(id))
            })
            .collect();
        new_ids.sort_unstable();
        let active = get(&state, "active_work_item_id")?;
        if new_ids.is_empty() && active.is_null() {
            let next = decide(env, repo_root, &state, &Value::Null, &Value::Null)?;
            return Ok(empty_result("no_progress", Vec::new(), next));
        }
        match new_ids.as_slice() {
            [new_id] if active.as_str() == Some(new_id) => (*new_id, Value::Null, &empty),
            _ => return Ok(empty_result("invalid", vec![reason("plan_start_item_ambiguous", format!(
                "new work items {}, active_work_item_id {}: exactly one new item, the active one, is the only legal outcome",
                py_repr_value(&json!(new_ids)), py_repr_value(active)
            ))], Value::Null)),
        }
    };

    let work_item = &items[item_id];
    let item_value = Value::from(item_id);
    let source_phase = &source["phase"];
    let target_phase = get(work_item, "phase")?;
    let version = get(work_item, "governing_workflow_version")?;
    let target =
        json!({"phase": target_phase, "state_identity": state_identity(&item_value, &state)?});
    let checkpoints = or(get(work_item, "checkpoints")?, &empty);
    let completed = checkpoint_delta(checkpoints, before_checkpoints, "COMPLETE")?;
    let started = checkpoint_delta(checkpoints, before_checkpoints, "IN_PROGRESS")?;
    let phase_changed = !py_eq(target_phase, source_phase);
    let recorded_stage = if phase_changed {
        k::_RECORDED_STAGES.to_value()[action_id].clone()
    } else {
        Value::Null
    };
    let evidence = evidence(&completed, &started, &recorded_stage);

    let mut invalid_reasons = Vec::new();
    if !edge_is_legal(id, source_phase, target_phase, version)? {
        invalid_reasons.push(reason(
            "illegal_edge",
            format!(
                "{action_id} has no legal edge {} -> {} at {}",
                py_str_value(source_phase),
                py_str_value(target_phase),
                py_repr_value(version)
            ),
        ));
    }
    if py_truthy(&completed) {
        let base = py_str_value(py_subscript(work_item, "base_commit")?);
        if let Err(e) =
            prove_checkpoint_completions(env.git, work_item, repo_root, &base, &completed)
        {
            let e = Raised::from(e);
            if !is_check_refusal(&e) {
                return Err(e);
            }
            invalid_reasons.push(reason("checkpoint_completion_unproven", refusal_detail(&e)));
        }
    }
    if member(target_phase, k::REVIEW_PHASES)? {
        if let Err(e) = assert_bundle_not_rejected(repo_root, item_id) {
            if !e.is_a("BundleRejectedError") {
                return Err(e.into());
            }
            invalid_reasons.push(reason("bundle_rejected", e.message()));
        }
    }
    if member(version, k::TWO_STAGE_VERSIONS)? && member(target_phase, k::PLAN_READY_PHASES)? {
        let content = WorktreeContent { git: env.git };
        let io = ReviewIo {
            content: &content,
            temp: env.temp,
        };
        let status = match plan_review_publication_status(repo_root, &state, item_id, &io) {
            Ok(result) => py_str_value(&result.fields["status"]),
            Err(e) if is_workflow_error(&e) => format!("{}: {}", e.class_name(), e.message()),
            Err(e) => return Err(e.into()),
        };
        if status != c::PLAN_REVIEW_STATUS_BOUND {
            invalid_reasons.push(reason(
                "plan_review_not_bound",
                format!(
                    "{} with plan_review_publication_status {status}",
                    py_str_value(target_phase)
                ),
            ));
        }
    }

    let result_basis = basis(env.git, repo_root, &state, &item_value)?;
    let next = decide(env, repo_root, &state, &item_value, &Value::Null)?;
    let edges = edge_set(id)?;
    let class = classify(
        action_id,
        edges.allowed_results,
        &mut invalid_reasons,
        py_subscript(&next, "disposition")?,
        || {
            Ok(phase_changed
                || same_phase_proof(&json!(edges.proof), decision, work_item, &completed)?)
        },
    )?;
    Ok(reconcile_result(
        class,
        source,
        target,
        evidence,
        invalid_reasons,
        result_basis,
        next,
    ))
}

/// CLI operation body. The decision file is read before any state checks.
pub fn op_reconcile(
    env: NextActionEnv<'_>,
    repo_root: &Path,
    path: &str,
    work_item_id: &Value,
) -> Result<Value, Raised> {
    reconcile(env, repo_root, &read_decision(path)?, work_item_id)
}

#[path = "protocol_reconcile_ops.rs"]
pub(crate) mod ops;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::SystemClock;
    use crate::forge::SystemEnviron;
    use crate::git::SystemGit;
    use crate::ids::SystemIds;
    use crate::protocol_catalogue::ROW_IDS;
    use crate::protocol_cli::{run, ProtocolCliSeams};
    use crate::protocol_rows::PENDING_ROWS;
    use crate::temp::{SystemTempRoot, TempRoot};
    use std::fs;
    use std::path::PathBuf;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            Self(SystemTempRoot.make_dir("reconcile-test-").unwrap())
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_state(root: &Path, phase: &str, version: &str) -> PathBuf {
        let path = root.join(c::DEFAULT_STATE_PATH);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            &path,
            json!({
                "schema_version": c::SCHEMA_VERSION,
                "active_work_item_id": "wi",
                "work_items": {"wi": {
                    "work_item_id": "wi",
                    "work_item_type": "process",
                    "work_item_kind": "process",
                    "phase": phase,
                    "governing_workflow_version": version,
                    "plan_revision": 1,
                    "base_commit": "a".repeat(40),
                    "checkpoints": {}
                }}
            })
            .to_string(),
        )
        .unwrap();
        path
    }

    fn plan_decision() -> Value {
        json!({
            "row": "7",
            "disposition": "automatic",
            "action": render_action(&json!("plan.author"), &json!("wi"), &Value::Null).unwrap(),
            "basis": {"work_item_id": "wi", "phase": "PLANNING",
                      "state_identity": "0".repeat(64), "checkpoints": {}},
            "snapshot": {"phase": "PLANNING", "governing_workflow_version": "2.2"}
        })
    }

    /// The first row of `PENDING_ROWS` that covers the pair, in catalogue order.
    fn first_pending_row(phase: &str, version: &str) -> Option<(&'static str, &'static str)> {
        ROW_IDS.iter().find_map(|id| {
            let (_, slice) = PENDING_ROWS.iter().find(|(pending, _)| pending == id)?;
            let row = row_meta(&json!(id)).unwrap();
            row_covers(row, &json!(phase), &json!(version))
                .unwrap()
                .then_some((*id, *slice))
        })
    }

    #[test]
    fn reconcile_reaches_pending_rows_even_after_invalid_evidence() {
        let git = SystemGit::default();
        let env = NextActionEnv::new(&git, &SystemTempRoot);
        let root = TestDir::new();
        // The decision is plan.author at PLANNING, so every other phase is an illegal edge, and
        // the catalogue is still evaluated. No pair is named here: at each pair the outcome is a
        // result (a landed row answered, or the state is refused), the exception of a landed row
        // this fixture is too thin for (row 28 runs git, and the root is no repository), or the
        // error of the first pending row covering it, whichever rows are pending when this runs.
        let mut reached = Vec::new();
        for phase in c::KNOWN_PHASES {
            for version in k::SUPPORTED_GOVERNING_VERSIONS {
                write_state(&root.0, phase, version);
                let Err(error) = reconcile(env, &root.0, &plan_decision(), &Value::Null) else {
                    continue;
                };
                if error.class_name() != "NotImplementedError" {
                    continue;
                }
                let (row, slice) = first_pending_row(phase, version)
                    .unwrap_or_else(|| panic!("({phase}, {version}): {}", error.message()));
                assert_eq!(
                    error.message(),
                    format!("workflow_protocol._row_{row} is not ported (step 6, slice {slice})"),
                    "({phase}, {version})"
                );
                reached.push(slice);
            }
        }
        // Each row slice opens the walk of at least one pair, so each pending slice is reached.
        for (_, slice) in PENDING_ROWS {
            assert!(reached.contains(slice), "slice {slice} was not reached");
        }
    }

    #[test]
    fn reconcile_leaves_state_bytes_and_mtime_untouched() {
        let git = SystemGit::default();
        let env = NextActionEnv::new(&git, &SystemTempRoot);
        let root = TestDir::new();
        let path = write_state(&root.0, "PLANNING", "2.2");
        let before = (
            fs::read(&path).unwrap(),
            fs::metadata(&path).unwrap().modified().unwrap(),
        );
        let result = reconcile(env, &root.0, &plan_decision(), &Value::Null).unwrap();
        assert_eq!(result["class"], "no_progress");
        assert_eq!(
            (
                fs::read(&path).unwrap(),
                fs::metadata(&path).unwrap().modified().unwrap()
            ),
            before
        );
        assert!(!root.0.join(c::STATE_LOCK_PATH).exists());
    }

    #[test]
    fn decision_reader_uses_the_port_json_domain() {
        let root = TestDir::new();
        let path = root.0.join("decision.json");
        for (text, expected) in [
            ("{\"x\":1.5}".to_owned(), "float"),           // DIV-FLOAT
            (r#"{"x":"\ud800"}"#.to_owned(), "surrogate"), // DIV-LONE-SURROGATE
            (format!("{}0{}", "[".repeat(1001), "]".repeat(1001)), "1000"), // DIV-NESTING
        ] {
            fs::write(&path, text).unwrap();
            let Raised::Protocol(error) = read_decision(path.to_str().unwrap()).unwrap_err() else {
                panic!("expected invalid_request");
            };
            assert_eq!(error.code, "invalid_request");
            assert!(error.message.contains(expected), "{}", error.message);
        }
    }

    #[test]
    fn a_decision_nested_200_000_levels_is_an_invalid_request_at_the_cli() {
        // DIV-NESTING. The C scanner of Python raises RecursionError at this depth, which
        // read_decision does not catch: internal_error, exit status 1. The reader here answers
        // its nesting refusal at any depth: invalid_request, exit status 2.
        let root = TestDir::new();
        let path = root.0.join("decision.json");
        let levels = 200_000;
        fs::write(&path, "[".repeat(levels) + &"]".repeat(levels)).unwrap();
        let git = SystemGit::default();
        let seams = ProtocolCliSeams {
            git: &git,
            temp: &SystemTempRoot,
            ids: &SystemIds,
            clock: &SystemClock,
            environ: &SystemEnviron,
        };
        let argv = ["reconcile", "--decision", path.to_str().unwrap()].map(String::from);
        let (body, status, _) = run(&seams, &argv, Some(&root.0));
        assert_eq!(status, 2);
        assert_eq!(body["error"]["code"], "invalid_request");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("nests deeper than 1000 levels"),
            "{message}"
        );
    }
}
