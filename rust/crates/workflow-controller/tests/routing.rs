//! Tests of the ported routing configuration and role derivation.
use workflow_controller::{
    routing::{self, UnknownKeys},
    value::Value,
};

fn text(s: &str) -> Value {
    Value::Str(s.into())
}

#[test]
fn test_the_role_set_is_closed_and_exactly_the_table() {
    assert_eq!(routing::ROLES.len(), routing::ROLE_ROUTES.len());
    for role in routing::ROLES {
        assert!(routing::route_for(role).is_some());
    }
}

#[test]
fn test_the_subagent_tools_name_the_installed_clis_delegation_tools() {
    assert_eq!(routing::SUBAGENT_TOOLS, ["Agent", "Workflow", "Skill"]);
}

#[test]
fn test_every_launchable_command_has_a_role() {
    for (stem, role) in routing::ROLE_BY_COMMAND_STEM {
        assert_eq!(
            routing::role_for(
                &text("PLANNING"),
                &format!("/{stem} wi-1"),
                &Value::Bool(false)
            )
            .unwrap(),
            *role
        );
    }
}

#[test]
fn test_milestone_implement_is_the_checkpoint_role_while_a_checkpoint_is_outstanding() {
    for complete in [Value::Bool(false), Value::None] {
        assert_eq!(
            routing::role_for(
                &text("IMPLEMENTING"),
                "/milestone-implement wi-1",
                &complete
            )
            .unwrap(),
            routing::MILESTONE_IMPLEMENT
        );
    }
}

#[test]
fn test_milestone_implement_is_the_self_review_role_for_the_final_pass() {
    assert_eq!(
        routing::role_for(
            &text("IMPLEMENTING"),
            "/milestone-implement wi-1",
            &Value::Bool(true)
        )
        .unwrap(),
        routing::MILESTONE_IMPLEMENT_SELF_REVIEW
    );
    for complete in [Value::Bool(true), Value::Bool(false), Value::None] {
        assert_eq!(
            routing::role_for(
                &text("SELF_REVIEWING_IMPLEMENTATION"),
                "/milestone-implement wi-1",
                &complete
            )
            .unwrap(),
            routing::MILESTONE_IMPLEMENT_SELF_REVIEW
        );
    }
}

#[test]
fn test_every_other_command_maps_to_its_own_role_whatever_the_phase() {
    for (stem, role) in routing::ROLE_BY_COMMAND_STEM
        .iter()
        .filter(|(s, _)| *s != "milestone-implement")
    {
        for phase in [
            "PLANNING",
            "IMPLEMENTING",
            "SELF_REVIEWING_IMPLEMENTATION",
            "",
        ] {
            assert_eq!(
                routing::role_for(&text(phase), &format!("/{stem} wi-1"), &Value::Bool(true))
                    .unwrap(),
                *role
            );
            assert_eq!(stem, role);
        }
    }
}

#[test]
fn test_an_unroutable_command_is_an_invariant_violation() {
    assert!(routing::role_for(&text("PLANNING"), "/prepare-review wi-1", &Value::None).is_err());
}

#[test]
fn test_a_value_is_a_non_empty_string_not_beginning_with_a_dash() {
    assert_eq!(
        routing::check_value(&text("claude-opus-5-5")),
        Ok("claude-opus-5-5")
    );
    for bad in [
        text(""),
        text("-c"),
        text("--resume"),
        Value::None,
        Value::int(5),
        Value::List(vec![text("x")]),
    ] {
        assert!(routing::check_value(&bad).is_err());
    }
}

#[test]
fn test_role_assignments() {
    assert_eq!(
        routing::parse_role_assignment("review-plan=m=x"),
        Ok(("review-plan".into(), "m=x".into()))
    );
    for bad in [
        "review-plan",
        "nobody=m",
        "review-plan=",
        "review-plan=--resume",
        "=m",
    ] {
        assert!(routing::parse_role_assignment(bad).is_err());
    }
}

#[test]
fn test_adapter_role_maps_every_routing_role_to_a_declared_one() {
    for role in routing::ROLES {
        assert!(routing::adapter_role(role).is_some());
        assert!(routing::check_role_harness(role, "claude-code").is_ok());
    }
    assert_eq!(routing::adapter_role("nobody"), None);
    assert!(routing::check_role_harness("nobody", "codex").is_err());
}

#[test]
fn test_harness_is_the_third_routable_field() {
    assert_eq!(routing::FIELDS, ["model", "effort", "harness"]);
}

#[test]
fn test_the_other_roles_still_refuse_codex() {
    for role in ["milestone-plan", "satisfy-gate"] {
        assert!(routing::parse_role_harness(&format!("{role}=codex")).is_err());
    }
}

#[test]
fn test_default_and_roles_are_optional() {
    let config = routing::parse_routing_config("{\"schema_version\":1}", "test").unwrap();
    assert_eq!(config.default, Value::Dict(vec![]));
    assert_eq!(config.roles, Value::Dict(vec![]));
}

#[test]
fn test_a_settings_section_with_no_fallback_is_unchanged() {
    let section = Value::Dict(vec![(
        "default".into(),
        Value::Dict(vec![("model".into(), text("claude-sonnet-5-5"))]),
    )]);
    let (config, ignored) =
        routing::validate_routing_mapping(&section, "s", "routing.", false, UnknownKeys::Ignore)
            .unwrap();
    assert!(ignored.is_empty());
    assert_eq!(config.chains, Value::Dict(vec![]));
}

#[test]
fn test_every_malformed_config_is_a_routing_config_error() {
    for source in [
        "{not json",
        "[1]",
        "{}",
        "{\"schema_version\":2}",
        "{\"schema_version\":true}",
        "{\"schema_version\":1,\"default\":{\"model\":\"\"}}",
        "{\"schema_version\":1,\"roles\":[]}",
        "{\"schema_version\":1,\"default\":{\"model\":\"a\",\"model\":\"b\"}}",
    ] {
        assert!(
            routing::parse_routing_config(source, "/cfg.json").is_err(),
            "{source}"
        );
    }
}

#[test]
fn test_the_accepted_pairs_follow_the_registry() {
    for role in routing::ROLES {
        let adapter_role = routing::adapter_role(role).unwrap();
        for adapter in workflow_controller::harness::ADAPTERS {
            assert_eq!(
                routing::check_role_harness(role, adapter.name).is_ok(),
                adapter.roles.contains(&adapter_role)
            );
        }
    }
}

#[test]
fn test_a_value_that_is_not_a_registered_name_is_refused() {
    for name in [
        text(""),
        text("claude"),
        text("-x"),
        Value::None,
        Value::int(5),
    ] {
        assert!(routing::check_harness(&name).is_err());
    }
}

#[test]
fn test_a_repeated_fallback_entry() {
    let source = r#"{"schema_version":1,"roles":{"review-plan":{"fallback":[{"harness":"claude-code","model":"m"},{"harness":"claude-code","model":"m"}]}}}"#;
    assert!(routing::parse_routing_config(source, "r.json")
        .unwrap_err()
        .to_string()
        .contains("repeats"));
}

#[test]
fn test_default_has_no_chain() {
    let source = r#"{"schema_version":1,"default":{"fallback":[]}}"#;
    assert!(routing::parse_routing_config(source, "r.json")
        .unwrap_err()
        .to_string()
        .contains("default.fallback"));
}

#[test]
fn test_a_full_config_parses() {
    let source = r#"{"schema_version":1,"default":{"model":"m","effort":"e"},"roles":{"review-plan":{"effort":"max"},"milestone-plan":{}}}"#;
    let config = routing::parse_routing_config(source, "test").unwrap();
    assert_eq!(config.default.get("model"), Some(&text("m")));
    assert_eq!(
        config.roles.get("review-plan").unwrap().get("effort"),
        Some(&text("max"))
    );
    assert_eq!(
        config.roles.get("milestone-plan"),
        Some(&Value::Dict(vec![]))
    );
}

#[test]
fn test_malformed_lists_and_entries() {
    for fallback in [
        r#"[]"#,
        r#"\"claude-code\""#,
        r#"[\"claude-code\"]"#,
        r#"[{\"model\":\"m\"}]"#,
        r#"[{\"harness\":\"claude-code\"}]"#,
        r#"[{\"harness\":\"claude-code\",\"model\":\"m\",\"speed\":\"fast\"}]"#,
        r#"[{\"harness\":\"claude-code\",\"model\":\"\"}]"#,
        r#"[{\"harness\":\"claude-code\",\"model\":\"m\",\"effort\":\"-x\"}]"#,
    ] {
        let source = format!(
            r#"{{"schema_version":1,"roles":{{"review-plan":{{"fallback":{fallback}}}}}}}"#
        )
        .replace("\\\"", "\"");
        assert!(
            routing::parse_routing_config(&source, "r.json").is_err(),
            "{source}"
        );
    }
}

#[test]
fn test_the_harness_is_judged_for_the_role() {
    let source = r#"{"schema_version":1,"roles":{"milestone-plan":{"fallback":[{"harness":"codex","model":"m"}]}}}"#;
    assert!(routing::parse_routing_config(source, "r.json").is_err());
    assert!(routing::check_role_harness("review-plan", "codex").is_ok());
}

#[test]
fn test_the_role_harness_option_parses_and_refuses() {
    assert_eq!(
        routing::parse_role_harness("review-plan=codex"),
        Ok(("review-plan".into(), "codex".into()))
    );
    for bad in [
        "review-plan",
        "nobody=codex",
        "milestone-plan=codex",
        "review-plan=",
        "review-plan=codex=extra",
    ] {
        assert!(routing::parse_role_harness(bad).is_err());
    }
}

#[test]
fn resolved_record_and_precedence() {
    let options = routing::RouteOverrides {
        cli_model: Some("global".into()),
        cli_role_models: vec![(routing::REVIEW_PLAN.into(), "role".into())],
        ..Default::default()
    };
    let route = routing::resolve_route(routing::REVIEW_PLAN, &options).unwrap();
    assert_eq!(route.model.as_deref(), Some("role"));
    assert_eq!(route.model_source, routing::SOURCE_ROLE_CLI);
    assert_eq!(
        route.to_record().get("fresh_session"),
        Some(&Value::Bool(true))
    );
}

#[test]
fn discovery_and_unknown_harness_extras() {
    assert!(routing::ModelDiscovery::new(vec![], "bad", None, None).is_err());
    let options = routing::RoutingOptions {
        harness_models: vec![("unknown".into(), vec!["x".into()])],
        ..Default::default()
    };
    assert!(routing::RoutingOptions::new(options).is_ok());
}

#[test]
fn effort_refusal_searches_the_whole_message_for_model_words() {
    let options = routing::RoutingOptions {
        overrides: routing::RouteOverrides {
            cli_effort: Some("routes the model".into()),
            ..Default::default()
        },
        ..Default::default()
    };
    let Err(routing::RoutingOptionsError::Config(error)) = routing::RoutingOptions::new(options)
    else {
        panic!("expected a routing refusal");
    };
    assert!(error.message.contains("accepted for claude-code"));
    assert!(error
        .evidence
        .iter()
        .any(|(key, value)| key == "field" && value == &text("model")));
}

#[test]
fn chain_preserves_fallback_sources_and_command_line_only_changes_first() {
    let raw = Value::Dict(vec![(
        "roles".into(),
        Value::Dict(vec![(
            routing::REVIEW_PLAN.into(),
            Value::Dict(vec![(
                "fallback".into(),
                Value::List(vec![Value::Dict(vec![
                    ("harness".into(), text("claude-code")),
                    ("model".into(), text("claude-sonnet-5-5")),
                ])]),
            )]),
        )]),
    )]);
    let (config, _) =
        routing::validate_routing_mapping(&raw, "config", "", false, UnknownKeys::Refuse).unwrap();
    let opts = routing::RoutingOptions::new(routing::RoutingOptions {
        overrides: routing::RouteOverrides {
            cli_role_models: vec![(routing::REVIEW_PLAN.into(), "claude-opus-5-5".into())],
            config: Some(config),
            ..Default::default()
        },
        ..Default::default()
    })
    .unwrap();
    let chain = opts.chain(routing::REVIEW_PLAN).unwrap();
    assert_eq!(chain.len(), 2);
    assert_eq!(chain[0].model_source, routing::SOURCE_ROLE_CLI);
    assert_eq!(chain[1].model.as_deref(), Some("claude-sonnet-5-5"));
    assert_eq!(chain[1].effort_source, routing::SOURCE_INHERIT);
}

#[test]
fn assignments_are_checked_in_insertion_order() {
    let options = routing::RoutingOptions {
        overrides: routing::RouteOverrides {
            cli_role_models: vec![("z-bad".into(), "x".into()), ("a-bad".into(), "x".into())],
            ..Default::default()
        },
        ..Default::default()
    };
    let Err(routing::RoutingOptionsError::Value(message)) = routing::RoutingOptions::new(options)
    else {
        panic!("expected value error")
    };
    assert!(message.contains("z-bad"));
}
