//! The legacy work items of slice 5l: `import_legacy_work_item` (D-Legacy phase 1, the dormant
//! `LEGACY_READY` entry), `retire_legacy_work_item` (D-Retire, `LEGACY_READY` to
//! `MILESTONE_COMPLETE`) and `migrate_plan_review_stage_keys` (the one-time stage-key
//! normalisation), with `build_approval_record` they need.
//!
//! The state is decoded JSON an agent may have hand-edited: a wrong type raises the exception
//! CPython raises, at the same point (D-011). Every argument the functions only store (the paths,
//! the commits, the evidence, the confirmation and the time) is kept as the decoded value it is.
//! `copy.deepcopy` is [`Value::clone`]: Python's copy meets the recursion limit between 400 and
//! 600 levels of nesting and Rust's does not (`DIV-NESTING`, issue 355).

use serde_json::{Map, Value};

use super::confirmation::validate_user_only_confirmation;
use super::defaults::{default_work_item, NewWorkItem};
use super::review_stages::py_plus_one;
use super::validate_leaf::{in_frozenset, normalize_plan_review_stages, validate_approval_record};
use crate::constants as c;
use crate::errors::WorkflowError;
use crate::fingerprint::validate_work_item_id;
use crate::git_transitions_5g2::{set_item, setdefault, subscript_mut};
use crate::pyfmt::ops::{py_get, py_in};
use crate::pyfmt::{py_eq, py_repr_value, py_truthy, py_type_name};
use crate::wferr::Error;

type R<T> = Result<T, Error>;

/// The keyword arguments of `build_approval_record` that the callers give a value; the others
/// default to `None` (`reviewed_bundle_id`, `approved_review_content_id`,
/// `review_content_manifest`, `reviewed_content_commit`, `legacy_evidence`, `policy_evidence`)
/// and `waived_guarantees` to the empty list.
#[derive(Debug, Clone, Copy)]
pub struct ApprovalArgs<'a> {
    pub basis: &'a Value,
    pub stage: &'a Value,
    pub user_confirmation: &'a Value,
    pub now: &'a Value,
    pub reviewed_bundle_id: &'a Value,
    pub approved_review_content_id: &'a Value,
    pub review_content_manifest: &'a Value,
    pub reviewed_content_commit: &'a Value,
    pub legacy_evidence: &'a Value,
    pub waived_guarantees: &'a [&'a str],
    pub policy_evidence: &'a Value,
}

/// `build_approval_record(...)` (line 14514): a D2-shaped record, validated before it is
/// returned. `policy_evidence` is a key of the record only when it is not `None`, so every other
/// record's bytes stay those of 2.7.0.
pub fn build_approval_record(a: &ApprovalArgs) -> Result<Value, WorkflowError> {
    let mut record = Map::new();
    let mut put = |key: &str, value: Value| record.insert(key.to_owned(), value);
    put("status", Value::from("CURRENT"));
    put("basis", a.basis.clone());
    put("reviewed_bundle_id", a.reviewed_bundle_id.clone());
    put(
        "approved_review_content_id",
        a.approved_review_content_id.clone(),
    );
    put("review_content_manifest", a.review_content_manifest.clone());
    put("reviewed_content_commit", a.reviewed_content_commit.clone());
    put("legacy_evidence", a.legacy_evidence.clone());
    put("user_confirmation", a.user_confirmation.clone());
    put(
        "waived_guarantees",
        Value::Array(
            a.waived_guarantees
                .iter()
                .map(|g| Value::from(*g))
                .collect(),
        ),
    );
    put("recorded_at", a.now.clone());
    if !a.policy_evidence.is_null() {
        put("policy_evidence", a.policy_evidence.clone());
    }
    let record = Value::Object(record);
    validate_approval_record(&record, a.stage)?;
    Ok(record)
}

/// The keyword arguments of `import_legacy_work_item` after `state`, as the decoded values the
/// function stores.
#[derive(Debug, Clone, Copy)]
pub struct LegacyImport<'a> {
    pub work_item_id: &'a Value,
    pub plan_path: &'a Value,
    pub registry_path: &'a Value,
    pub base_commit: &'a Value,
    pub reviewed_content_commit: &'a Value,
    pub approved_review_content_id: &'a Value,
    pub legacy_evidence: &'a Value,
    pub user_confirmation: &'a Value,
    pub now: &'a Value,
}

/// `import_legacy_work_item(state, *, ...)` (line 18785): creates the dormant `LEGACY_READY`
/// entry of a milestone built and reviewed under Workflow v1, on a copy of the state, with the
/// `LEGACY_V1` technical approval. The id is validated first; an id already in `work_items` is
/// never a re-import (`LegacyImportAlreadyExistsError`); `active_work_item_id` is left alone.
pub fn import_legacy_work_item(state: &Value, a: &LegacyImport) -> R<Value> {
    validate_work_item_id(a.work_item_id)?;
    let mut new_state = state.clone();
    let work_items = setdefault(&mut new_state, "work_items", Value::Object(Map::new()))?;
    if py_in(a.work_item_id, work_items)? {
        return Err(Error::workflow(
            "LegacyImportAlreadyExistsError",
            format!(
                "{} already exists -- legacy import is a one-time act, never a re-import",
                py_repr_value(a.work_item_id)
            ),
        ));
    }
    let none = Value::Null;
    let technical_approval = build_approval_record(&ApprovalArgs {
        basis: &Value::from("LEGACY_V1"),
        stage: &Value::from("implementation"),
        user_confirmation: a.user_confirmation,
        now: a.now,
        reviewed_bundle_id: &none,
        approved_review_content_id: a.approved_review_content_id,
        review_content_manifest: &none,
        reviewed_content_commit: a.reviewed_content_commit,
        legacy_evidence: a.legacy_evidence,
        waived_guarantees: &["no_bundle_id", "no_telemetry"],
        policy_evidence: &none,
    })?;
    let mut work_item = default_work_item(&NewWorkItem {
        work_item_id: a.work_item_id,
        work_item_type: &Value::from("product"),
        work_item_kind: &Value::from("product"),
        plan_path: a.plan_path,
        registry_path: a.registry_path,
        governing_workflow_version: &Value::from("1"),
        plan_revision: &Value::from(1),
        last_transition: a.now,
        mapping_path: &none,
        base_commit: &none,
    })?;
    set_item(&mut work_item, "phase", Value::from("LEGACY_READY"))?;
    set_item(&mut work_item, "technical_approval", technical_approval)?;
    set_item(&mut work_item, "base_commit", a.base_commit.clone())?;
    let id = a.work_item_id.as_str().expect("a validated id is a str");
    set_item(work_items, id, work_item)?;
    Ok(new_state)
}

/// `retire_legacy_work_item(state, work_item_id, now, user_confirmation)` (line 18960): moves a
/// dormant `LEGACY_READY` item to `MILESTONE_COMPLETE` on a copy of the state, changing four
/// fields of that one item (`phase`, `current_checkpoint_id`, `state_revision`,
/// `last_transition`). It refuses, in this order, a confirmation that fails
/// `validate_user_only_confirmation` for the id and the stage `retirement`, an unknown id or a
/// phase other than `LEGACY_READY` (`LegacyRetirementWrongPhaseError`), the active item
/// (`LegacyRetirementActiveItemError`) and unfinished children
/// (`LegacyRetirementUnfinishedChildrenError`).
pub fn retire_legacy_work_item(
    state: &Value,
    work_item_id: &Value,
    now: &Value,
    user_confirmation: &Value,
) -> R<Value> {
    validate_user_only_confirmation(user_confirmation, work_item_id, &Value::from("retirement"))?;
    // the confirmation named the id through `re.escape`, so it is a `str`
    let id = work_item_id.as_str().expect("a confirmed id is a str");
    let empty = Value::Object(Map::new());
    let items = py_get(state, "work_items")?.filter(|v| py_truthy(v));
    let work_item = py_get(items.unwrap_or(&empty), id)?;
    let Some(work_item @ Value::Object(_)) = work_item else {
        return Err(Error::workflow(
            "LegacyRetirementWrongPhaseError",
            format!("{} names no work item", py_repr_value(work_item_id)),
        ));
    };
    let phase = py_get(work_item, "phase")?.unwrap_or(&Value::Null);
    if phase.as_str() != Some("LEGACY_READY") {
        return Err(Error::workflow(
            "LegacyRetirementWrongPhaseError",
            format!(
                "{} is not LEGACY_READY (phase={}) -- retirement only closes a dormant legacy entry",
                py_repr_value(work_item_id),
                py_repr_value(phase)
            ),
        ));
    }
    let active = py_get(state, "active_work_item_id")?.unwrap_or(&Value::Null);
    if py_eq(active, work_item_id) {
        return Err(Error::workflow(
            "LegacyRetirementActiveItemError",
            format!(
                "{} is the active work item -- a dormant legacy item is never active",
                py_repr_value(work_item_id)
            ),
        ));
    }
    let children = super::completion::incomplete_children(state, id)?;
    if !children.is_empty() {
        let listed = Value::Array(children.into_iter().map(Value::String).collect());
        return Err(Error::workflow(
            "LegacyRetirementUnfinishedChildrenError",
            format!(
                "{} has unfinished child work item(s) {}",
                py_repr_value(work_item_id),
                py_repr_value(&listed)
            ),
        ));
    }
    let mut new_state = state.clone();
    let new_item = subscript_mut(subscript_mut(&mut new_state, "work_items")?, id)?;
    set_item(new_item, "phase", Value::from("MILESTONE_COMPLETE"))?;
    set_item(new_item, "current_checkpoint_id", Value::Null)?;
    let revision = py_get(new_item, "state_revision")?
        .cloned()
        .unwrap_or_else(|| Value::from(1));
    set_item(new_item, "state_revision", py_plus_one(&revision)?)?;
    set_item(new_item, "last_transition", now.clone())?;
    Ok(new_state)
}

/// `migrate_plan_review_stage_keys(state)` (line 13941): on a copy of the state, every work item
/// whose phase is not terminal and whose `plan_review_stages` is not `None` gets that dict
/// replaced with `normalize_plan_review_stages` of it. The items are visited in order, and the
/// first that fails (a malformed item, an unhashable phase, an ambiguous ledger) ends the run.
pub fn migrate_plan_review_stage_keys(state: &Value) -> R<Value> {
    let mut new_state = state.clone();
    let empty = Value::Object(Map::new());
    let items = py_get(&new_state, "work_items")?.unwrap_or(&empty);
    let Value::Object(_) = items else {
        return Err(Error::builtin(
            "AttributeError",
            format!("'{}' object has no attribute 'values'", py_type_name(items)),
        ));
    };
    let ids: Vec<String> = match items {
        Value::Object(m) => m.keys().cloned().collect(),
        _ => Vec::new(),
    };
    for id in ids {
        let work_item = subscript_mut(subscript_mut(&mut new_state, "work_items")?, &id)?;
        if in_frozenset(
            py_get(work_item, "phase")?.unwrap_or(&Value::Null),
            c::TERMINAL_PHASES,
        )? {
            continue;
        }
        let Some(stages) = py_get(work_item, "plan_review_stages")?.filter(|v| !v.is_null()) else {
            continue;
        };
        let normalized = normalize_plan_review_stages(stages)?;
        set_item(work_item, "plan_review_stages", normalized)?;
    }
    Ok(new_state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text<T: std::fmt::Debug>(r: R<T>) -> String {
        let e = r.unwrap_err();
        format!("{}: {}", e.class_name(), e.message())
    }

    fn keys(v: &Value) -> Vec<String> {
        v.as_object().unwrap().keys().cloned().collect()
    }

    fn import_args<'a>(id: &'a Value, text: &'a Value, now: &'a Value) -> LegacyImport<'a> {
        LegacyImport {
            work_item_id: id,
            plan_path: text,
            registry_path: &Value::Null,
            base_commit: text,
            reviewed_content_commit: text,
            approved_review_content_id: text,
            legacy_evidence: text,
            user_confirmation: text,
            now,
        }
    }

    #[test]
    fn import_creates_the_dormant_entry_and_leaves_the_input_alone() {
        let s = json!({"work_items": {"a": {"phase": "X"}}, "active_work_item_id": "a"});
        let (id, t, now) = (json!("legacy-1"), json!("confirmed"), json!("2026-12-07"));
        let out = import_legacy_work_item(&s, &import_args(&id, &t, &now)).unwrap();
        assert_eq!(s["work_items"].as_object().unwrap().len(), 1);
        assert_eq!(out["active_work_item_id"], "a");
        assert_eq!(keys(&out["work_items"]), ["a", "legacy-1"]);
        let item = &out["work_items"]["legacy-1"];
        assert_eq!(item["phase"], "LEGACY_READY");
        assert_eq!(item["governing_workflow_version"], "1");
        assert_eq!(item["work_item_type"], "product");
        assert_eq!(item["plan_revision"], 1);
        assert_eq!(item["last_transition"], "2026-12-07");
        assert_eq!(item["base_commit"], "confirmed");
        assert_eq!(
            item["technical_approval"],
            json!({"status": "CURRENT", "basis": "LEGACY_V1", "reviewed_bundle_id": null,
                   "approved_review_content_id": "confirmed", "review_content_manifest": null,
                   "reviewed_content_commit": "confirmed", "legacy_evidence": "confirmed",
                   "user_confirmation": "confirmed",
                   "waived_guarantees": ["no_bundle_id", "no_telemetry"],
                   "recorded_at": "2026-12-07"})
        );
        // the entry keeps `default_work_item`'s key order
        assert_eq!(
            keys(item)[..4],
            [
                "work_item_type",
                "work_item_kind",
                "work_item_id",
                "parent_work_item_id"
            ]
        );
    }

    #[test]
    fn import_creates_the_work_items_dict_of_a_state_without_one() {
        let (id, t, now) = (json!("legacy-1"), json!("c"), json!("n"));
        let out = import_legacy_work_item(&json!({"z": 1}), &import_args(&id, &t, &now)).unwrap();
        assert_eq!(keys(&out), ["z", "work_items"]);
    }

    #[test]
    fn import_refuses_in_python_s_order() {
        let (t, now) = (json!("c"), json!("n"));
        let s = json!({"work_items": {"a": {}}});
        // the id first, even from a state that is not a dict
        let id = json!("Bad id");
        assert!(text(import_legacy_work_item(
            &json!([]),
            &import_args(&id, &t, &now)
        ))
        .starts_with("InvalidWorkItemIdError"));
        let id = json!("a");
        assert_eq!(
            text(import_legacy_work_item(&s, &import_args(&id, &t, &now))),
            "LegacyImportAlreadyExistsError: 'a' already exists -- legacy import is a one-time \
             act, never a re-import"
        );
        // the existing id is refused before the confirmation is looked at
        let empty = json!("");
        assert!(
            text(import_legacy_work_item(&s, &import_args(&id, &empty, &now)))
                .starts_with("LegacyImportAlreadyExistsError")
        );
        let id = json!("b");
        assert_eq!(
            text(import_legacy_work_item(&s, &import_args(&id, &empty, &now))),
            "InvalidApprovalRecordError: approval record must set a non-empty user_confirmation"
        );
        assert_eq!(
            text(import_legacy_work_item(
                &json!([]),
                &import_args(&id, &t, &now)
            )),
            "AttributeError: 'list' object has no attribute 'setdefault'"
        );
        // a `str` container answers the `in` and then refuses the item assignment
        assert_eq!(
            text(import_legacy_work_item(
                &json!({"work_items": "xyz"}),
                &import_args(&id, &t, &now)
            )),
            "TypeError: 'str' object does not support item assignment"
        );
        assert!(text(import_legacy_work_item(
            &json!({"work_items": "abc"}),
            &import_args(&id, &t, &now)
        ))
        .starts_with("LegacyImportAlreadyExistsError"));
    }

    #[test]
    fn the_approval_record_carries_policy_evidence_only_when_given() {
        let (basis, stage) = (Value::from("LEGACY_V1"), Value::from("implementation"));
        let (none, c) = (Value::Null, Value::from("confirmed"));
        let mut args = ApprovalArgs {
            basis: &basis,
            stage: &stage,
            user_confirmation: &c,
            now: &c,
            reviewed_bundle_id: &none,
            approved_review_content_id: &none,
            review_content_manifest: &none,
            reviewed_content_commit: &none,
            legacy_evidence: &none,
            waived_guarantees: &[],
            policy_evidence: &none,
        };
        let plain = build_approval_record(&args).unwrap();
        assert!(plain.get("policy_evidence").is_none());
        assert_eq!(plain["waived_guarantees"], json!([]));
        let evidence = json!({"x": 1});
        args.policy_evidence = &evidence;
        // a non-POLICY_SATISFIED record may not carry evidence: it is in the record, then refused
        assert_eq!(
            text(build_approval_record(&args).map_err(Error::from)),
            "InvalidApprovalRecordError: policy_evidence belongs to a POLICY_SATISFIED record only, not a LEGACY_V1 one"
        );
        let wrong = Value::from("nope");
        args.policy_evidence = &none;
        args.stage = &wrong;
        assert_eq!(
            text(build_approval_record(&args).map_err(Error::from)),
            "InvalidApprovalRecordError: unknown approval stage: 'nope'"
        );
    }

    #[test]
    fn a_policy_satisfied_record_holds_every_field_in_order_with_policy_evidence_last() {
        let digest = "d1g3st";
        let evidence = json!({
            "policy_digest": digest, "policy_source": "src", "file_digest": "fd",
            "adopted_digest": "ad", "adopted_at": "then", "requirements": ["r"],
            "inputs": {"i": 1}, "floor_digest": "fl", "trust": "t", "evaluated_at": "now",
            "workflow_release": "2.9"
        });
        let (basis, stage) = (
            Value::from("POLICY_SATISFIED"),
            Value::from("implementation"),
        );
        let confirmation = Value::from(format!("{}{digest}", c::POLICY_CONFIRMATION_PREFIX));
        let (now, bundle) = (Value::from("2026-12-07T01:02:03Z"), Value::from("bundle-7"));
        let (content_id, commit) = (Value::from("rcid-9"), Value::from("c0ffee"));
        let manifest = json!([{"path": "docs/a.md"}, {"path": "docs/b.md"}]);
        let legacy = Value::from("the evidence");
        let args = ApprovalArgs {
            basis: &basis,
            stage: &stage,
            user_confirmation: &confirmation,
            now: &now,
            reviewed_bundle_id: &bundle,
            approved_review_content_id: &content_id,
            review_content_manifest: &manifest,
            reviewed_content_commit: &commit,
            legacy_evidence: &legacy,
            waived_guarantees: &["no_bundle_id", "no_telemetry"],
            policy_evidence: &evidence,
        };
        let record = build_approval_record(&args).unwrap();
        let keys: Vec<&str> = record
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            keys,
            [
                "status",
                "basis",
                "reviewed_bundle_id",
                "approved_review_content_id",
                "review_content_manifest",
                "reviewed_content_commit",
                "legacy_evidence",
                "user_confirmation",
                "waived_guarantees",
                "recorded_at",
                "policy_evidence"
            ]
        );
        assert_eq!(
            record,
            json!({
                "status": "CURRENT",
                "basis": "POLICY_SATISFIED",
                "reviewed_bundle_id": "bundle-7",
                "approved_review_content_id": "rcid-9",
                "review_content_manifest": [{"path": "docs/a.md"}, {"path": "docs/b.md"}],
                "reviewed_content_commit": "c0ffee",
                "legacy_evidence": "the evidence",
                "user_confirmation": confirmation,
                "waived_guarantees": ["no_bundle_id", "no_telemetry"],
                "recorded_at": "2026-12-07T01:02:03Z",
                "policy_evidence": evidence
            })
        );
    }

    fn retiring() -> Value {
        json!({"work_items": {
            "old": {"phase": "LEGACY_READY", "current_checkpoint_id": "C1", "state_revision": 4,
                    "last_transition": "then", "technical_approval": {"basis": "LEGACY_V1"}},
            "other": {"phase": "IMPLEMENTING"}}, "active_work_item_id": "other"})
    }

    const OK: &str = "retirement of old";

    #[test]
    fn retire_changes_four_fields_of_one_item() {
        let s = retiring();
        let out = retire_legacy_work_item(&s, &json!("old"), &json!("now"), &json!(OK)).unwrap();
        assert_eq!(s["work_items"]["old"]["phase"], "LEGACY_READY");
        assert_eq!(
            out["work_items"]["old"],
            json!({"phase": "MILESTONE_COMPLETE", "current_checkpoint_id": null,
                   "state_revision": 5, "last_transition": "now",
                   "technical_approval": {"basis": "LEGACY_V1"}})
        );
        assert_eq!(out["work_items"]["other"], s["work_items"]["other"]);
        assert_eq!(
            keys(&out["work_items"]["old"]),
            [
                "phase",
                "current_checkpoint_id",
                "state_revision",
                "last_transition",
                "technical_approval"
            ]
        );
        // absent fields are appended in the order the writer sets them
        let bare = json!({"work_items": {"old": {"phase": "LEGACY_READY"}}});
        let out = retire_legacy_work_item(&bare, &json!("old"), &json!("n"), &json!(OK)).unwrap();
        assert_eq!(
            keys(&out["work_items"]["old"]),
            [
                "phase",
                "current_checkpoint_id",
                "state_revision",
                "last_transition"
            ]
        );
        assert_eq!(out["work_items"]["old"]["state_revision"], 2);
    }

    #[test]
    fn retire_refuses_in_python_s_order() {
        let (id, now) = (json!("old"), json!("now"));
        // the confirmation is judged before the state is read
        assert!(text(retire_legacy_work_item(
            &json!(5),
            &id,
            &now,
            &json!("nope")
        ))
        .starts_with("UserConfirmationRejectedError"));
        assert_eq!(
            text(retire_legacy_work_item(&json!(5), &id, &now, &json!(OK))),
            "AttributeError: 'int' object has no attribute 'get'"
        );
        assert_eq!(
            text(retire_legacy_work_item(&json!({}), &id, &now, &json!(OK))),
            "LegacyRetirementWrongPhaseError: 'old' names no work item"
        );
        assert_eq!(
            text(retire_legacy_work_item(
                &json!({"work_items": [1]}),
                &id,
                &now,
                &json!(OK)
            )),
            "AttributeError: 'list' object has no attribute 'get'"
        );
        assert_eq!(
            text(retire_legacy_work_item(
                &json!({"work_items": {"old": []}}),
                &id,
                &now,
                &json!(OK)
            )),
            "LegacyRetirementWrongPhaseError: 'old' names no work item"
        );
        let mut s = retiring();
        s["work_items"]["old"]["phase"] = json!("IMPLEMENTING");
        assert_eq!(
            text(retire_legacy_work_item(&s, &id, &now, &json!(OK))),
            "LegacyRetirementWrongPhaseError: 'old' is not LEGACY_READY (phase='IMPLEMENTING') -- \
             retirement only closes a dormant legacy entry"
        );
        let mut s = retiring();
        s["active_work_item_id"] = json!("old");
        s["work_items"]["kid"] = json!({"parent_work_item_id": "old", "phase": "PLANNING"});
        assert_eq!(
            text(retire_legacy_work_item(&s, &id, &now, &json!(OK))),
            "LegacyRetirementActiveItemError: 'old' is the active work item -- a dormant legacy \
             item is never active"
        );
        s["active_work_item_id"] = json!("other");
        assert_eq!(
            text(retire_legacy_work_item(&s, &id, &now, &json!(OK))),
            "LegacyRetirementUnfinishedChildrenError: 'old' has unfinished child work item(s) ['kid']"
        );
        s["work_items"]["kid"]["phase"] = json!("MILESTONE_COMPLETE");
        assert!(retire_legacy_work_item(&s, &id, &now, &json!(OK)).is_ok());
        let mut s = retiring();
        s["work_items"]["old"]["state_revision"] = json!("3");
        assert_eq!(
            text(retire_legacy_work_item(&s, &id, &now, &json!(OK))),
            "TypeError: can only concatenate str (not \"int\") to str"
        );
    }

    #[test]
    fn migrate_normalizes_the_live_items_and_skips_the_terminal_ones() {
        let s = json!({"work_items": {
            "live": {"phase": "PLANNING", "plan_review_stages": {
                "local_model_plan_review": {"a": 1}, "review_content_id": "r"}},
            "done": {"phase": "MILESTONE_COMPLETE", "plan_review_stages": {"local_model_plan_review": 1}},
            "none": {"phase": "PLANNING", "plan_review_stages": null},
            "absent": {"phase": "PLANNING"}}});
        let out = migrate_plan_review_stage_keys(&s).unwrap();
        assert_eq!(
            out["work_items"]["live"]["plan_review_stages"],
            json!({"LOCAL_MODEL_PLAN_REVIEW": {"a": 1}, "review_content_id": "r"})
        );
        assert_eq!(out["work_items"]["done"], s["work_items"]["done"]);
        assert_eq!(out["work_items"]["absent"], s["work_items"]["absent"]);
        assert_eq!(migrate_plan_review_stage_keys(&out).unwrap(), out);
    }

    #[test]
    fn migrate_ends_at_the_first_item_that_fails() {
        let bad = json!({"phase": "PLANNING", "plan_review_stages": {
            "local_model_plan_review": 1, "LOCAL_MODEL_PLAN_REVIEW": 2}});
        let s = json!({"work_items": {"a": bad, "b": 5}});
        assert!(text(migrate_plan_review_stage_keys(&s))
            .starts_with("AmbiguousPlanReviewStageKeyError"));
        let s = json!({"work_items": {"b": 5, "a": bad}});
        assert_eq!(
            text(migrate_plan_review_stage_keys(&s)),
            "AttributeError: 'int' object has no attribute 'get'"
        );
        assert_eq!(
            text(migrate_plan_review_stage_keys(&json!({"work_items": [1]}))),
            "AttributeError: 'list' object has no attribute 'values'"
        );
        assert_eq!(
            text(migrate_plan_review_stage_keys(&json!([]))),
            "AttributeError: 'list' object has no attribute 'get'"
        );
        assert_eq!(
            migrate_plan_review_stage_keys(&json!({})).unwrap(),
            json!({})
        );
        assert_eq!(
            text(migrate_plan_review_stage_keys(
                &json!({"work_items": {"a": {"phase": ["x"]}}})
            )),
            "TypeError: cannot use 'list' as a set element (unhashable type: 'list')"
        );
    }
}
