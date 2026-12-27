use super::{claude_results, field, list, TWO_RESULTS};
use workflow_controller::value::{dumps, loads, Value};
use workflow_controller::worker_stream::{
    session_telemetry, PROBLEM_CUMULATIVE_NOT_ADVANCED, PROBLEM_NO_RESULT,
};

fn telemetry_result(changes: &str) -> Value {
    let Value::Dict(mut event) = loads(
        r#"{
            "type": "result", "subtype": "success", "is_error": false, "session_id": "s",
            "num_turns": 1, "duration_ms": 10, "duration_api_ms": 100, "total_cost_usd": 1.0,
            "usage": {"input_tokens": 1, "output_tokens": 2,
                      "cache_creation_input_tokens": 3, "cache_read_input_tokens": 4},
            "modelUsage": {"m": {"inputTokens": 10, "outputTokens": 20,
                                 "cacheCreationInputTokens": 30, "cacheReadInputTokens": 40,
                                 "costUSD": 1.0}}
        }"#,
    )
    .unwrap() else {
        unreachable!();
    };
    let Value::Dict(changes) = loads(changes).unwrap() else {
        panic!("expected result fields");
    };
    for (name, value) in changes {
        let entry = event.iter_mut().find(|(key, _)| *key == name).unwrap();
        entry.1 = value;
    }
    Value::Dict(event)
}

#[test]
fn test_the_two_result_contract_fixture_by_hand() {
    let block = session_telemetry(claude_results(TWO_RESULTS)).unwrap();
    assert_eq!(field(&block, "results"), &Value::int(2));
    assert_eq!(field(&block, "turns"), &Value::int(127 + 8));
    assert_eq!(field(&block, "duration_ms"), &Value::int(2224988 + 288682));
    assert_eq!(
        field(&block, "tokens"),
        &Value::Dict(vec![
            ("input".into(), Value::int(244 + 18)),
            ("output".into(), Value::int(174346 + 10729)),
            ("cache_creation".into(), Value::int(454660 + 18641)),
            ("cache_read".into(), Value::int(33010876 + 3800308)),
        ])
    );
    let cost = Value::Float(24.249237599999997);
    assert_eq!(field(&block, "cost_usd"), &cost);
    assert_eq!(field(&block, "duration_api_ms"), &Value::int(2719274));
    let model = field(&block, "models.claude-opus-5-5");
    assert_eq!(field(model, "output"), &Value::int(326896));
    assert_eq!(field(model, "cost_usd"), &cost);
    assert_eq!(
        field(&block, "problems"),
        &loads(&format!(
            r#"[{{"kind": "{PROBLEM_CUMULATIVE_NOT_ADVANCED}", "result_index": 1}}]"#
        ))
        .unwrap()
    );
}

#[test]
fn test_a_lower_later_cumulative_figure_keeps_the_maximum() {
    let high = telemetry_result(
        r#"{"duration_api_ms": 500, "total_cost_usd": 5.0,
            "modelUsage": {"m": {"inputTokens": 9, "outputTokens": 90,
                                 "cacheCreationInputTokens": 900, "cacheReadInputTokens": 9000,
                                 "costUSD": 5.0}}}"#,
    );
    let low = telemetry_result(
        r#"{"duration_api_ms": 200, "total_cost_usd": 2.0,
            "modelUsage": {"m": {"inputTokens": 1, "outputTokens": 10,
                                 "cacheCreationInputTokens": 100, "cacheReadInputTokens": 1000,
                                 "costUSD": 2.0}}}"#,
    );
    let block = session_telemetry([&high, &low]).unwrap();
    assert_eq!(field(&block, "cost_usd"), &Value::Float(5.0));
    assert_eq!(field(&block, "duration_api_ms"), &Value::int(500));
    assert_eq!(
        field(&block, "models"),
        &loads(
            r#"{"m": {"input": 9, "output": 90, "cache_creation": 900,
                      "cache_read": 9000, "cost_usd": 5.0}}"#
        )
        .unwrap()
    );
    assert!(list(field(&block, "problems")).is_empty());
}

#[test]
fn test_per_field_maximum_across_models_and_results() {
    let first = telemetry_result(
        r#"{"total_cost_usd": 1.0,
            "modelUsage": {"a": {"inputTokens": 5, "outputTokens": 1,
                                 "cacheCreationInputTokens": 1, "cacheReadInputTokens": 1,
                                 "costUSD": 1.0}}}"#,
    );
    let second = telemetry_result(
        r#"{"total_cost_usd": 2.0,
            "modelUsage": {"a": {"inputTokens": 1, "outputTokens": 7,
                                 "cacheCreationInputTokens": 1, "cacheReadInputTokens": 1,
                                 "costUSD": 1.5},
                           "b": {"inputTokens": 2, "outputTokens": 2,
                                 "cacheCreationInputTokens": 2, "cacheReadInputTokens": 2,
                                 "costUSD": 0.5}}}"#,
    );
    let block = session_telemetry([&first, &second]).unwrap();
    assert_eq!(
        field(&block, "models.a"),
        &loads(
            r#"{"input": 5, "output": 7, "cache_creation": 1, "cache_read": 1, "cost_usd": 1.5}"#
        )
        .unwrap()
    );
    assert_eq!(field(&block, "models.b.cost_usd"), &Value::Float(0.5));
}

#[test]
fn test_four_results_sum_and_advance() {
    let results = [107, 18, 11, 8].into_iter().enumerate().map(|(index, turns)| {
        let cost = index + 1;
        telemetry_result(&format!(
            r#"{{"num_turns": {turns}, "duration_ms": {}, "duration_api_ms": {},
                 "total_cost_usd": {cost}.0,
                 "usage": {{"input_tokens": {turns}, "output_tokens": {turns},
                            "cache_creation_input_tokens": {turns}, "cache_read_input_tokens": {turns}}},
                 "modelUsage": {{"m": {{"inputTokens": 10, "outputTokens": 20,
                                       "cacheCreationInputTokens": 30, "cacheReadInputTokens": 40,
                                       "costUSD": {cost}.0}}}}}}"#,
            10 * turns,
            100 * cost,
        ))
    }).collect::<Vec<_>>();
    let block = session_telemetry(&results).unwrap();
    assert_eq!(field(&block, "results"), &Value::int(4));
    assert_eq!(field(&block, "turns"), &Value::int(144));
    assert_eq!(field(&block, "duration_ms"), &Value::int(1440));
    assert_eq!(field(&block, "cost_usd"), &Value::Float(4.0));
    assert_eq!(field(&block, "duration_api_ms"), &Value::int(400));
    assert_eq!(
        field(&block, "tokens"),
        &loads(r#"{"input": 144, "output": 144, "cache_creation": 144, "cache_read": 144}"#)
            .unwrap()
    );
}

#[test]
fn test_not_advanced_needs_non_zero_usage() {
    let same = telemetry_result("{}");
    let idle = telemetry_result(
        r#"{"usage": {"input_tokens": 0, "output_tokens": 0,
                     "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}"#,
    );
    let block = session_telemetry([&same, &idle]).unwrap();
    assert!(list(field(&block, "problems")).is_empty());

    let block = session_telemetry([&same, &same.clone(), &same.clone()]).unwrap();
    let indexes: Vec<_> = list(field(&block, "problems"))
        .iter()
        .map(|problem| field(problem, "result_index"))
        .collect();
    assert_eq!(indexes, [&Value::int(1), &Value::int(2)]);
}

#[test]
fn test_malformed_usage_gives_null_figures_and_problems() {
    let cases = [
        ("usage missing", None, "tokens", "missing_field", "usage"),
        (
            "usage not an object",
            Some(r#"{"usage": [1]}"#),
            "tokens",
            "invalid_field",
            "usage",
        ),
        (
            "a token not a number",
            Some(
                r#"{"usage": {"input_tokens": "7", "output_tokens": 1,
                               "cache_creation_input_tokens": 1, "cache_read_input_tokens": 1}}"#,
            ),
            "tokens.input",
            "invalid_field",
            "usage.input_tokens",
        ),
        (
            "cost missing",
            None,
            "cost_usd",
            "missing_field",
            "total_cost_usd",
        ),
        (
            "turns a boolean",
            Some(r#"{"num_turns": true}"#),
            "turns",
            "invalid_field",
            "num_turns",
        ),
        (
            "modelUsage missing",
            None,
            "models",
            "missing_field",
            "modelUsage",
        ),
        (
            "a model not an object",
            Some(r#"{"modelUsage": {"m": 3}}"#),
            "models.m",
            "invalid_field",
            "modelUsage.m",
        ),
    ];
    let good = telemetry_result("{}");
    for (name, changes, nulled, kind, input_field) in cases {
        let bad = if let Some(changes) = changes {
            telemetry_result(changes)
        } else {
            let Value::Dict(mut entries) = good.clone() else {
                unreachable!();
            };
            entries.retain(|(key, _)| key != input_field);
            Value::Dict(entries)
        };
        let block = session_telemetry([&good, &bad]).unwrap();
        let problem = loads(&format!(
            r#"{{"kind": "{kind}", "field": "{input_field}", "result_index": 1}}"#
        ))
        .unwrap();
        assert!(list(field(&block, "problems")).contains(&problem), "{name}");
        let value = field(&block, nulled);
        if let Value::Dict(entries) = value {
            assert!(!entries.is_empty(), "{name}: {nulled}");
            assert!(
                entries.iter().all(|(_, val)| *val == Value::None),
                "{name}: {nulled}"
            );
        } else {
            assert_eq!(value, &Value::None, "{name}: {nulled}");
        }
        if nulled != "turns" {
            assert_eq!(field(&block, "turns"), &Value::int(2), "{name}");
        }
    }
}

#[test]
fn test_no_result_and_junk_never_raise() {
    let block = session_telemetry([]).unwrap();
    assert_eq!(field(&block, "results"), &Value::int(0));
    for name in ["turns", "cost_usd", "models"] {
        assert_eq!(field(&block, name), &Value::None);
    }
    assert_eq!(
        field(&block, "problems"),
        &loads(&format!(r#"[{{"kind": "{PROBLEM_NO_RESULT}"}}]"#)).unwrap()
    );

    let junk = loads(r#"["junk", null, {"usage": {"input_tokens": NaN}}]"#).unwrap();
    let block = session_telemetry(list(&junk)).unwrap();
    assert_eq!(field(&block, "results"), &Value::int(3));
    assert_eq!(field(&block, "turns"), &Value::None);
    serde_json::from_str::<serde_json::Value>(&dumps(&block).unwrap()).unwrap();
}
