//! Tests of `target_state` under the names of `tests/test_target_state.py`. The `c10-target-*`
//! parity cases compare every refusal and value with Python.

mod target_repo;

use std::path::Path;

use serde_json::{json, Value as Json};
use workflow_controller::decision::{KNOWN_PHASES, NO_PHASE_WIRE, TERMINAL_PHASES};
use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::evidence::STATE_REL_PATH;
use workflow_controller::runtime::Raised;
use workflow_controller::target_state::{read, select_work_item, WorkflowSnapshot};
use workflow_controller::value::{loads, Value};

use target_repo::Target;

const CONFIG: &str = "docs/ai-workflow/WORKFLOW_CONFIG.json";

/// A work item with `over` laid over the usual fields.
fn item(id: &str, over: Json) -> Json {
    let mut item = json!({
        "work_item_id": id, "work_item_type": "product", "governing_workflow_version": "2.1",
        "phase": "IMPLEMENTING", "current_checkpoint_id": "CP2", "last_completed_checkpoint_id": "CP1",
        "checkpoints": {"CP1": {"status": "COMPLETE"}, "CP2": {"status": "IN_PROGRESS"}},
        "parent_work_item_id": null, "state_revision": 7,
    });
    for (key, value) in over.as_object().unwrap() {
        item[key] = value.clone();
    }
    item
}

fn state(work_items: Json, active: Json) -> String {
    json!({"schema_version": 1, "active_work_item_id": active, "work_items": work_items})
        .to_string()
}

fn repository(work_items: Json, active: Json) -> Target {
    let target = Target::new();
    target.write(STATE_REL_PATH, state(work_items, active));
    target
}

fn snapshot(work_items: Json, active: Json) -> WorkflowSnapshot {
    read(&repository(work_items, active).root).unwrap()
}

/// Three finished work items of this repository with their registries: a
/// copy, so that a commit of the live state needs no Rust run.
fn own_repository() -> WorkflowSnapshot {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/own_repository");
    let found = read(&root).unwrap();
    assert_eq!(found.work_items.len(), 3);
    found
}

fn refusal(root: &Path) -> ControllerError {
    match read(root) {
        Err(Raised::Refusal(error)) => error,
        other => panic!("{other:?}"),
    }
}

fn evidence<'a>(error: &'a ControllerError, key: &str) -> &'a Value {
    let found = error.evidence.iter().find(|(known, _)| known == key);
    &found.unwrap_or_else(|| panic!("no {key}")).1
}

fn value(json: Json) -> Value {
    loads(&json.to_string()).unwrap()
}

mod read_happy_path_test {
    use super::*;

    #[test]
    fn test_well_formed_state_reads_cleanly() {
        let target = repository(json!({"wi-1": item("wi-1", json!({}))}), json!("wi-1"));
        let config = json!({"default_workflow_version": "2.1", "supported_versions": ["1", "2.1"]});
        target.write(CONFIG, config.to_string());
        let found = read(&target.root).unwrap();
        assert_eq!(found.schema_version, Value::int(1));
        assert_eq!(found.active_work_item_id.as_deref(), Some("wi-1"));
        assert_eq!(found.default_workflow_version.as_deref(), Some("2.1"));
        let versions = vec!["1".to_owned(), "2.1".to_owned()];
        assert_eq!(found.supported_versions, Some(versions));
        assert_eq!(found.raw_path, target.root.join(STATE_REL_PATH));
        let view = found.work_item("wi-1").unwrap();
        assert_eq!(view.phase, "IMPLEMENTING");
        assert_eq!(view.current_checkpoint_id, value(json!("CP2")));
        assert_eq!(view.last_completed_checkpoint_id, value(json!("CP1")));
        assert_eq!(view.state_revision, Value::int(7));
        assert_eq!(view.registry_complete, None);
        assert!(view.incomplete_children.is_empty());
    }

    #[test]
    fn test_missing_workflow_config_yields_none_default_version() {
        let found = snapshot(json!({}), Json::Null);
        assert_eq!(found.default_workflow_version, None);
        assert_eq!(found.supported_versions, None);
    }

    fn configured(config: Json) -> WorkflowSnapshot {
        let item = item("wi-1", json!({"governing_workflow_version": "2.2"}));
        let target = repository(json!({ "wi-1": item }), json!("wi-1"));
        target.write(CONFIG, config.to_string());
        read(&target.root).unwrap()
    }

    #[test]
    fn test_2_2_supported_versions_and_governing_version_read_correctly() {
        let config =
            json!({"default_workflow_version": "2.2", "supported_versions": ["1", "2.1", "2.2"]});
        let found = configured(config);
        assert_eq!(found.default_workflow_version.as_deref(), Some("2.2"));
        assert_eq!(found.supported_versions.unwrap(), ["1", "2.1", "2.2"]);
        let view = &found.work_items[0].1;
        assert_eq!(view.governing_workflow_version, value(json!("2.2")));
    }

    #[test]
    fn test_supported_versions_absent_yields_none() {
        let found = configured(json!({"default_workflow_version": "2.1"}));
        assert_eq!(found.default_workflow_version.as_deref(), Some("2.1"));
        assert_eq!(found.supported_versions, None);
    }

    #[test]
    fn test_supported_versions_not_a_list_of_strings_yields_none() {
        let found = configured(json!({"supported_versions": ["1", 2.1]}));
        assert_eq!(found.supported_versions, None);
    }

    #[test]
    fn test_real_repository_own_workflow_state_reads_cleanly() {
        let found = own_repository();
        assert!(!found.work_items.is_empty());
        if let Some(active) = &found.active_work_item_id {
            assert!(found.work_item(active).is_some());
        }
    }
}

mod missing_state_test {
    use super::*;

    #[test]
    fn test_no_state_file_refuses_missing() {
        let target = Target::new();
        let error = refusal(&target.root);
        assert_eq!(error.kind, ErrorKind::MissingWorkflowStateError);
        let root = value(json!(target.text()));
        assert_eq!(evidence(&error, "root"), &root);
    }
}

mod malformed_state_test {
    use super::*;

    fn malformed(text: &str) -> ControllerError {
        let target = Target::new();
        target.write(STATE_REL_PATH, text);
        let error = refusal(&target.root);
        assert_eq!(error.kind, ErrorKind::MalformedWorkflowStateError);
        error
    }

    #[test]
    fn test_invalid_json_refuses_malformed() {
        malformed("{not valid json at all");
    }

    #[test]
    fn test_non_object_json_refuses_malformed() {
        malformed("[1, 2, 3]");
    }

    #[test]
    fn test_missing_schema_version_refuses_malformed() {
        malformed(r#"{"work_items": {}}"#);
    }

    #[test]
    fn test_wrong_schema_version_refuses_malformed() {
        let error = malformed(r#"{"schema_version": 2}"#);
        assert_eq!(evidence(&error, "schema_version"), &Value::int(2));
    }

    #[test]
    fn test_work_item_key_id_mismatch_refuses_malformed() {
        let wi = item("not-the-key", json!({}));
        let error = malformed(&state(json!({ "wi-1": wi }), Json::Null));
        assert_eq!(evidence(&error, "key"), &value(json!("wi-1")));
        let declared = value(json!("not-the-key"));
        assert_eq!(evidence(&error, "declared_work_item_id"), &declared);
    }

    #[test]
    fn test_active_work_item_id_naming_absent_item_refuses_malformed() {
        let wi = item("wi-1", json!({}));
        let error = malformed(&state(json!({ "wi-1": wi }), json!("does-not-exist")));
        let named = value(json!("does-not-exist"));
        assert_eq!(evidence(&error, "active_work_item_id"), &named);
    }

    #[test]
    fn test_work_items_not_an_object_refuses_malformed() {
        malformed(&state(json!(["not", "an", "object"]), Json::Null));
    }
}

mod unknown_phase_test {
    use super::*;

    #[test]
    fn test_phase_outside_known_set_refuses() {
        let wi = item("wi-1", json!({"phase": "SOME_MADE_UP_PHASE"}));
        let target = repository(json!({ "wi-1": wi }), json!("wi-1"));
        let error = refusal(&target.root);
        assert_eq!(error.kind, ErrorKind::UnknownPhaseError);
        let phase = value(json!("SOME_MADE_UP_PHASE"));
        assert_eq!(evidence(&error, "phase"), &phase);
    }

    #[test]
    fn test_legacy_ready_is_a_known_non_terminal_phase() {
        let wi = item("wi-1", json!({"phase": "LEGACY_READY"}));
        let found = snapshot(json!({ "wi-1": wi }), json!("wi-1"));
        assert_eq!(found.work_items[0].1.phase, "LEGACY_READY");
        assert!(!TERMINAL_PHASES.contains(&"LEGACY_READY"));
    }
}

mod select_work_item_test {
    use super::*;

    fn pair(phase_a: &str, phase_b: &str, active: Json) -> WorkflowSnapshot {
        let a = item("a", json!({ "phase": phase_a }));
        let b = item("b", json!({ "phase": phase_b }));
        snapshot(json!({"a": a, "b": b}), active)
    }

    fn selected(snapshot: &WorkflowSnapshot, asked: Option<&str>) -> Option<String> {
        let found = select_work_item(snapshot, asked).unwrap();
        found.map(|view| view.work_item_id.clone())
    }

    fn ambiguous(snapshot: &WorkflowSnapshot, asked: Option<&str>) -> ControllerError {
        let error = select_work_item(snapshot, asked).unwrap_err();
        assert_eq!(error.kind, ErrorKind::AmbiguousWorkItemError);
        error
    }

    #[test]
    fn test_explicit_override_wins_over_active() {
        let found = pair("IMPLEMENTING", "IMPLEMENTING", json!("a"));
        assert_eq!(selected(&found, Some("b")).as_deref(), Some("b"));
    }

    #[test]
    fn test_explicit_override_absent_refuses_ambiguous() {
        let found = snapshot(json!({"a": item("a", json!({}))}), Json::Null);
        let error = ambiguous(&found, Some("does-not-exist"));
        assert_eq!(evidence(&error, "candidates"), &value(json!(["a"])));
    }

    #[test]
    fn test_falls_back_to_active_work_item_id() {
        let found = pair("IMPLEMENTING", "IMPLEMENTING", json!("b"));
        assert_eq!(selected(&found, None).as_deref(), Some("b"));
    }

    #[test]
    fn test_falls_back_to_sole_non_terminal_item() {
        let found = pair("MILESTONE_COMPLETE", "IMPLEMENTING", Json::Null);
        assert_eq!(selected(&found, None).as_deref(), Some("b"));
    }

    #[test]
    fn test_multiple_non_terminal_candidates_refuses_ambiguous() {
        let found = pair("IMPLEMENTING", "PLANNING", Json::Null);
        let error = ambiguous(&found, None);
        assert_eq!(evidence(&error, "candidates"), &value(json!(["a", "b"])));
    }

    #[test]
    fn test_zero_non_terminal_candidates_returns_no_work_item_yet() {
        let found = pair("MILESTONE_COMPLETE", "MILESTONE_COMPLETE", Json::Null);
        assert_eq!(selected(&found, None), None);
    }

    #[test]
    fn test_zero_work_items_at_all_returns_no_work_item_yet() {
        assert_eq!(selected(&snapshot(json!({}), Json::Null), None), None);
    }

    #[test]
    fn test_explicit_work_item_id_absent_still_refuses_ambiguous_even_with_zero_candidates() {
        let error = ambiguous(&snapshot(json!({}), Json::Null), Some("does-not-exist"));
        let asked = value(json!("does-not-exist"));
        assert_eq!(evidence(&error, "requested"), &asked);
    }
}

mod no_phase_sentinel_test {
    use super::*;

    #[test]
    fn test_no_phase_wire_is_the_reserved_literal_and_not_a_known_phase() {
        assert_eq!(NO_PHASE_WIRE, "__NO_PHASE__");
        assert!(!KNOWN_PHASES.contains(&NO_PHASE_WIRE));
    }
}

mod incomplete_children_test {
    use super::*;

    #[test]
    fn test_reverse_lookup_finds_non_terminal_children_only() {
        let child = |id: &str, phase: &str| {
            item(id, json!({"parent_work_item_id": "parent", "phase": phase}))
        };
        let found = snapshot(
            json!({
                "parent": item("parent", json!({})),
                "child-open": child("child-open", "IMPLEMENTING"),
                "child-done": child("child-done", "MILESTONE_COMPLETE"),
            }),
            Json::Null,
        );
        let children = |id| found.work_item(id).unwrap().incomplete_children.clone();
        assert_eq!(children("parent"), ["child-open"]);
        assert!(children("child-open").is_empty());
    }
}

mod registry_complete_test {
    use super::*;

    const DONE: [&str; 2] = ["CP1", "CP2"];

    fn with_registry(path: &str, complete: &[&str], registry: Option<String>) -> Target {
        let checkpoints = complete
            .iter()
            .map(|id| ((*id).to_owned(), json!({"status": "COMPLETE"})))
            .collect::<serde_json::Map<_, _>>();
        let wi = item(
            "wi-1",
            json!({"registry_path": path, "checkpoints": checkpoints}),
        );
        let target = repository(json!({ "wi-1": wi }), Json::Null);
        if let Some(registry) = registry {
            target.write(path, registry);
        }
        target
    }

    fn registry(id: &str, checkpoints: Json) -> Option<String> {
        Some(json!({"work_item_id": id, "checkpoints": checkpoints}).to_string())
    }

    fn both() -> Json {
        json!([{"id": "CP1"}, {"id": "CP2"}])
    }

    fn complete(target: &Target) -> Option<bool> {
        read(&target.root).unwrap().work_items[0]
            .1
            .registry_complete
    }

    fn malformed(target: &Target) -> ControllerError {
        let error = refusal(&target.root);
        assert_eq!(error.kind, ErrorKind::MalformedTargetRegistryError);
        error
    }

    #[test]
    fn test_no_registry_path_is_none() {
        let found = snapshot(json!({"wi-1": item("wi-1", json!({}))}), Json::Null);
        assert_eq!(found.work_items[0].1.registry_complete, None);
    }

    #[test]
    fn test_all_checkpoints_complete_is_true() {
        let target = with_registry("registry.json", &DONE, registry("wi-1", both()));
        assert_eq!(complete(&target), Some(true));
    }

    #[test]
    fn test_outstanding_checkpoint_is_false() {
        let target = with_registry("registry.json", &DONE[..1], registry("wi-1", both()));
        assert_eq!(complete(&target), Some(false));
    }

    #[test]
    fn test_missing_registry_file_refuses_malformed() {
        malformed(&with_registry("does-not-exist.json", &DONE, None));
    }

    #[test]
    fn test_unparseable_registry_refuses_malformed() {
        let target = with_registry("registry.json", &DONE, Some("{not valid json".into()));
        malformed(&target);
    }

    #[test]
    fn test_cross_linked_registry_refuses_malformed() {
        let other = registry("some-other-work-item", both());
        let error = malformed(&with_registry("registry.json", &DONE, other));
        let declared = value(json!("some-other-work-item"));
        assert_eq!(evidence(&error, "declared_work_item_id"), &declared);
    }

    #[test]
    fn test_registry_path_escaping_repository_refuses_malformed() {
        let target = with_registry("../outside.json", &DONE, registry("wi-1", both()));
        malformed(&target);
    }

    #[test]
    fn test_empty_checkpoints_array_refuses_malformed() {
        let target = with_registry("registry.json", &DONE, registry("wi-1", json!([])));
        malformed(&target);
    }

    #[test]
    fn test_this_repository_own_registry_reads_as_a_boolean() {
        let found = own_repository();
        let mut views = found.work_items.iter();
        assert!(views.any(|(_, view)| view.registry_complete.is_some()));
    }
}

mod implementation_review_fields_test {
    use super::*;

    fn read_with(over: Json) -> Result<WorkflowSnapshot, Raised> {
        let wi = item("wi-1", over);
        read(&repository(json!({ "wi-1": wi }), json!("wi-1")).root)
    }

    fn fields(over: Json) -> (Value, Vec<Value>) {
        let (_, view) = read_with(over).unwrap().work_items.remove(0);
        (
            view.implementation_review_stages,
            view.technical_review_block_pins,
        )
    }

    #[test]
    fn test_fields_are_read_verbatim() {
        let ledger =
            json!({"review_content_id": "c", "MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW": null});
        let pins = json!([{"bundle_id": "d", "review_content_id": "c"}]);
        let over =
            json!({"implementation_review_stages": ledger, "technical_review_block_pins": pins});
        let (stages, found) = fields(over);
        assert_eq!(stages, value(ledger));
        assert_eq!(Value::List(found), value(pins));
    }

    #[test]
    fn test_absent_fields_read_as_none_and_empty() {
        let null =
            json!({"implementation_review_stages": null, "technical_review_block_pins": null});
        for over in [json!({}), null] {
            assert_eq!(fields(over), (Value::None, Vec::new()));
        }
    }

    #[test]
    fn test_a_malformed_ledger_is_carried_verbatim_for_the_fail_closed_reader() {
        let ledger = json!(["not", "an", "object"]);
        let (stages, _) = fields(json!({ "implementation_review_stages": ledger }));
        assert_eq!(stages, value(ledger));
    }

    #[test]
    fn test_malformed_pins_refuse_rather_than_read_as_no_pins() {
        let shapes = [
            json!({"bundle_id": "d"}),
            json!("d"),
            json!([["d"]]),
            json!([{}, 7]),
        ];
        for pins in shapes {
            match read_with(json!({ "technical_review_block_pins": pins })) {
                Err(Raised::Refusal(error)) => {
                    assert_eq!(error.kind, ErrorKind::MalformedWorkflowStateError);
                    assert!(error.message.contains("technical_review_block_pins"));
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
