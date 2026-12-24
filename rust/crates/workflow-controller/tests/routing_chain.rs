use workflow_controller::routing::{self, RouteOverrides, RoutingOptions};

fn parse(entry: &str) -> routing::RoutingConfig {
    routing::parse_routing_config(
        &format!(r#"{{"schema_version":1,"roles":{{"review-plan":{entry}}}}}"#),
        "r.json",
    )
    .unwrap()
}
fn options(config: routing::RoutingConfig) -> RoutingOptions {
    RoutingOptions::new(RoutingOptions {
        overrides: RouteOverrides {
            config: Some(config),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap()
}
#[test]
fn test_a_fallback_entry_equal_to_the_first_route_loads() {
    let config = parse(
        r#"{"model":"claude-opus-5-5","effort":"medium","harness":"claude-code","fallback":[{"harness":"claude-code","model":"claude-opus-5-5","effort":"medium"}]}"#,
    );
    assert_eq!(
        options(config).chain(routing::REVIEW_PLAN).unwrap().len(),
        2
    );
}
#[test]
fn test_the_harness_is_judged_for_the_role() {
    let err = routing::parse_routing_config(r#"{"schema_version":1,"roles":{"review-plan":{"fallback":[{"harness":"nope","model":"m"}]}}}"#, "r.json").unwrap_err();
    assert!(err.message.contains("fallback[1].harness"));
    assert!(err.message.contains("nope"));
    assert!(routing::check_role_harness(routing::REVIEW_PLAN, "codex").is_ok());
}
#[test]
fn test_default_has_no_chain() {
    let err = routing::parse_routing_config(r#"{"schema_version":1,"default":{"fallback":[{"harness":"claude-code","model":"claude-sonnet-5-5"}]},"roles":{"review-plan":{}}}"#, "r.json").unwrap_err();
    assert!(err.message.contains("default.fallback"));
    assert!(err.message.contains("not allowed"));
}

#[test]
fn test_malformed_lists_and_entries() {
    use workflow_controller::value::Value;
    let cases = [
        (
            r#"[]"#,
            vec!["roles.review-plan.fallback", "non-empty list"],
            None,
        ),
        (r#""claude-code""#, vec!["non-empty list"], None),
        (r#"{"harness":"claude-code"}"#, vec!["non-empty list"], None),
        (
            r#"["claude-code"]"#,
            vec!["roles.review-plan.fallback[1]", "object"],
            Some(("entry", Value::int(1))),
        ),
        (r#"[{"model":"m"}]"#, vec!["fallback[1]", "harness"], None),
        (
            r#"[{"harness":"claude-code"}]"#,
            vec!["fallback[1]", "model"],
            None,
        ),
        (
            r#"[{"harness":"claude-code","model":"claude-sonnet-5-5","speed":"fast"}]"#,
            vec!["fallback[1].speed", "not a key"],
            Some((
                "unknown_keys",
                Value::List(vec![Value::Str("speed".into())]),
            )),
        ),
        (
            r#"[{"harness":"claude-code","model":""}]"#,
            vec!["fallback[1].model"],
            None,
        ),
        (
            r#"[{"harness":"claude-code","model":"claude-sonnet-5-5","effort":"-x"}]"#,
            vec!["fallback[1].effort"],
            None,
        ),
    ];
    for (fallback, words, evidence) in cases {
        let source = format!(
            r#"{{"schema_version":1,"roles":{{"review-plan":{{"fallback":{fallback}}}}}}}"#
        );
        let err = routing::parse_routing_config(&source, "r.json").unwrap_err();
        for word in words {
            assert!(err.message.contains(word), "{}", err.message);
        }
        if let Some((key, value)) = evidence {
            assert!(
                err.evidence.contains(&(key.into(), value)),
                "{:?}",
                err.evidence
            );
        }
    }
}
#[test]
fn test_a_repeated_fallback_entry() {
    use workflow_controller::value::Value;
    let err = routing::parse_routing_config(r#"{"schema_version":1,"roles":{"review-plan":{"fallback":[{"harness":"claude-code","model":"claude-sonnet-5-5"},{"harness":"claude-code","model":"claude-sonnet-5-5"}]}}}"#, "r.json").unwrap_err();
    assert!(err.message.contains("fallback[2]"));
    assert!(err.message.contains("repeats"));
    assert!(err.evidence.contains(&("entry".into(), Value::int(2))));
}
