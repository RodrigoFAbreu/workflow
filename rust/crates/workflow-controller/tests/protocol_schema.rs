use serde_json::{json, Value as Json};
use std::collections::BTreeSet;
use workflow_controller::protocol_schema::{
    open_enums, previously_open_enums, schema, Schema, ValidationError, ENUM_RULES,
};
use workflow_controller::value::{loads, Value};

fn value(v: &Json) -> Value {
    loads(&v.to_string()).unwrap()
}
fn make(v: Json) -> Schema {
    Schema::new(value(&v)).unwrap()
}
fn violation(r: Result<(), ValidationError>) -> String {
    match r {
        Err(ValidationError::Violation(e)) => e.to_string(),
        other => panic!("expected violation: {other:?}"),
    }
}
fn decision() -> Json {
    json!({"row":"7","basis":{"work_item_id":"wi","state_revision":3,"state_identity":"a".repeat(64),"phase":"PLANNING","head":"b".repeat(40),"checkpoints":{"CP1":"COMPLETE"}},"snapshot":{"phase":"PLANNING"},"disposition":"automatic","action":{"id":"plan.author","arguments":{"work_item_id":"wi"},"invocation":"/milestone-plan wi","worker":{"role":"planner","fresh_session":true,"independent_of":[],"user_only":false},"allowed_results":["progress","gate_reached"]},"satisfied_by":null,"alternatives":[],"reason":{"code":"plan_needed","text":"a plan is needed","remedy":null}})
}
fn envelope(op: &str, result: Json) -> Json {
    json!({"protocol":{"name":"workflow-orchestration","version":"1.0"},"workflow_release":"2.7.0","operation":op,"ok":true,"result":result})
}
fn refusal(code: &str) -> Json {
    json!({"protocol":{"name":"workflow-orchestration","version":"1.0"},"workflow_release":"2.7.0","operation":"next-action","ok":false,"error":{"code":code,"message":"m","retryable":true,"native":null}})
}
fn validate(doc: &Json) -> Result<(), ValidationError> {
    schema().validate_envelope(&value(doc))?;
    if doc["ok"] == true && doc["result"].is_object() {
        schema().validate_result(doc["operation"].as_str().unwrap(), &value(&doc["result"]))?;
    }
    Ok(())
}
#[test]
fn test_every_keyword_the_published_schema_uses_is_supported() {
    assert!(Schema::new(loads(include_str!("../src/protocol_schema.json")).unwrap()).is_ok());
}
#[test]
fn test_a_keyword_outside_the_subset_is_rejected_at_load() {
    for k in ["oneOf", "pattern", "minimum", "const", "format", "if"] {
        let mut s = json!({"type":"object","properties":{"a":{}}});
        s["properties"]["a"][k] = json!(1);
        assert!(Schema::new(value(&s)).unwrap_err().to_string().contains(k));
    }
}
#[test]
fn test_a_nested_unsupported_keyword_is_rejected() {
    assert!(Schema::new(value(&json!({"$defs":{"x":{"items":{"anyOf":[]}}}}))).is_err());
}
#[test]
fn test_an_unresolvable_or_remote_ref_is_rejected() {
    for r in ["#/$defs/missing", "https://example.invalid/schema.json"] {
        assert!(Schema::new(value(&json!({"$ref":r}))).is_err());
    }
}
#[test]
fn test_an_unknown_type_name_is_rejected() {
    assert!(Schema::new(value(&json!({"type":"float"}))).is_err());
}
#[test]
fn test_annotation_keywords_load_and_change_nothing() {
    let s = make(json!({"$schema":"x","$id":"y","title":"t","description":"d","type":"object"}));
    assert!(s.validate_envelope(&value(&json!({}))).is_ok());
    violation(s.validate_envelope(&value(&json!([]))));
}
#[test]
fn test_a_published_shape_validates() {
    assert!(validate(&envelope("next-action", decision())).is_ok());
    assert!(validate(&refusal("stale_decision")).is_ok());
}
#[test]
fn test_wrong_type_and_missing_required_fail() {
    let mut d = envelope("next-action", decision());
    d["ok"] = json!("yes");
    assert!(violation(validate(&d)).contains("$.ok"));
    let mut d = envelope("next-action", decision());
    d.as_object_mut().unwrap().remove("workflow_release");
    assert!(violation(validate(&d)).contains("workflow_release"));
    let mut d = envelope("next-action", decision());
    d["result"].as_object_mut().unwrap().remove("row");
    assert!(violation(validate(&d)).contains("row"));
    let mut d = envelope("next-action", decision());
    d["result"]["basis"]["state_revision"] = json!("3");
    assert!(violation(validate(&d)).contains("state_revision"));
}
#[test]
fn test_a_boolean_is_not_an_integer() {
    let mut d = decision();
    d["basis"]["state_revision"] = json!(true);
    violation(validate(&envelope("next-action", d)));
}
#[test]
fn test_the_protocol_name_enum_still_fails() {
    let mut d = decision();
    d["action"]["allowed_results"] = json!(["progress", "a_result_a_minor_adds"]);
    assert!(validate(&envelope("next-action", d)).is_ok());
    let mut d = envelope("next-action", decision());
    d["protocol"] = json!({"name":"other","version":"1.0"});
    violation(validate(&d));
}
#[test]
fn test_a_minor_extension_validates() {
    let mut d = decision();
    d["new_top_level"] = json!({"anything":1});
    d["basis"]["extra"] = json!(1);
    d["action"]["id"] = json!("plan.future_action");
    d["action"]["extra"] = json!([1]);
    d["action"]["worker"]["extra"] = json!(true);
    let mut action = decision()["action"].clone();
    action["id"] = json!("another.future_action");
    action["extra"] = json!("x");
    d["alternatives"] = json!([action]);
    let mut e = envelope("next-action", d);
    e["protocol"]["version"] = json!("1.1");
    e["added_envelope_field"] = json!(1);
    assert!(validate(&e).is_ok());
}
#[test]
fn test_the_open_enums_accept_an_unknown_value_but_not_a_wrong_type() {
    let mut d = decision();
    d["disposition"] = json!("deferred");
    d["satisfied_by"] = json!("functional_evidence");
    d["action"]["worker"]["role"] = json!("robot");
    assert!(validate(&envelope("next-action", d)).is_ok());
    assert!(validate(&refusal("a_future_code")).is_ok());
    let mut d = decision();
    d["disposition"] = json!(7);
    violation(validate(&envelope("next-action", d)));
}
#[test]
fn test_an_unknown_check_id_validates() {
    let mut r =
        json!({"healthy":true,"checks":[{"id":"future_check","status":"pass","detail":"ok"}]});
    assert!(validate(&envelope("verify", r.clone())).is_ok());
    r["checks"][0]["status"] = json!("maybe");
    assert!(validate(&envelope("verify", r)).is_ok());
}
#[test]
fn test_a_result_for_an_unlisted_operation_is_a_violation() {
    assert!(
        violation(schema().validate_result("teleport", &value(&json!({})))).contains("no result")
    );
}
fn locations(node: &Json, pointer: &str, found: &mut BTreeSet<String>) {
    if node.get("enum").is_some() {
        found.insert(pointer.into());
    }
    for k in ["$defs", "properties"] {
        if let Some(children) = node.get(k).and_then(Json::as_object) {
            for (n, c) in children {
                locations(c, &format!("{pointer}/{k}/{n}"), found);
            }
        }
    }
    if let Some(c) = node.get("items") {
        locations(c, &format!("{pointer}/items"), found);
    }
    if let Some(c) = node.get("additionalProperties").filter(|c| c.is_object()) {
        locations(c, &format!("{pointer}/additionalProperties"), found);
    }
}
#[test]
fn test_every_enum_location_of_the_schema_has_a_rule_and_no_rule_is_stray() {
    let mut found = BTreeSet::new();
    locations(
        &serde_json::from_str::<Json>(include_str!("../src/protocol_schema.json")).unwrap(),
        "#",
        &mut found,
    );
    assert_eq!(
        found,
        ENUM_RULES.iter().map(|(p, _)| p.to_string()).collect()
    );
    assert_eq!(ENUM_RULES.len(), 20);
}
#[test]
fn test_every_rule_is_one_of_the_four() {
    assert!(ENUM_RULES
        .iter()
        .all(|(_, r)| ["identity", "advisory", "blocked", "ignored"].contains(r)));
}
#[test]
fn test_the_seven_previously_open_enums_stay_open_by_name() {
    assert_eq!(previously_open_enums().len(), 7);
    assert!(previously_open_enums()
        .iter()
        .all(|p| open_enums().contains(p)));
}
#[test]
fn test_only_the_protocol_name_is_closed() {
    let closed: Vec<_> = ENUM_RULES
        .iter()
        .filter(|(p, _)| !open_enums().contains(p))
        .map(|(p, _)| *p)
        .collect();
    assert_eq!(
        closed,
        vec!["#/$defs/envelope/properties/protocol/properties/name"]
    );
}
#[test]
fn test_a_value_the_schema_does_not_list_is_accepted_at_every_open_enum() {
    for p in open_enums() {
        let mut root: Json =
            serde_json::from_str(include_str!("../src/protocol_schema.json")).unwrap();
        root["$ref"] = json!(p);
        assert!(
            make(root)
                .validate_envelope(&value(&json!("a_value_a_minor_release_adds")))
                .is_ok(),
            "{p}"
        );
    }
}
#[test]
fn test_the_protocol_name_still_refuses_a_different_value() {
    let mut d = envelope("next-action", decision());
    d["protocol"]["name"] = json!("another-protocol");
    violation(schema().validate_envelope(&value(&d)));
}
#[test]
fn test_an_unknown_value_in_a_whole_answer_validates() {
    let d = envelope(
        "verify",
        json!({"healthy":true,"checks":[{"id":"a_new_check","status":"a_new_status","detail":"d"}]}),
    );
    assert!(validate(&d).is_ok());
}
#[test]
fn test_ref_cycle_is_a_schema_error() {
    let s = make(json!({"$ref":"#"}));
    assert!(matches!(
        s.validate_envelope(&value(&json!({}))),
        Err(ValidationError::Schema(_))
    ));
}
