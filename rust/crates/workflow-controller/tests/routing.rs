//! Tests of the ported routing configuration and role derivation.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde_json::{json, Value as Json};
use workflow_controller::{
    errors::{ControllerError, ErrorKind},
    harness,
    routing::{
        self, ModelDiscovery, ResolvedRoute, RouteOverrides, RoutingConfig, RoutingOptions,
        RoutingOptionsError, UnknownKeys,
    },
    value::{dumps, loads, Value},
    worker,
};
use workflow_core::temp::{SystemTempRoot, TempRoot};

const NAMED_ROLES: &[&str] = &[
    "milestone-implement",
    "apply-plan-review",
    "apply-implementation-review",
    "review-plan",
    "review-implementation",
    "apply-functional-review",
    "apply-pr-review",
];
const SELF_REVIEW: &str = "milestone-implement-self-review";
const TESTER: &str = "functional-tester";
const INHERIT_ROLES: &[&str] = &[
    "milestone-plan",
    "record-manual-plan-review",
    "record-manual-implementation-review",
    "prepare-functional-review",
];
const VALIDATORS: [(&str, &str, &str); 2] = [
    ("satisfy-gate", "claude-haiku-5-5", "high"),
    ("satisfy-gate-acceptance", "claude-sonnet-5-5", "medium"),
];
const SINGLE_AGENT_ROLES: &[&str] = &[
    SELF_REVIEW,
    "review-plan",
    "review-implementation",
    "satisfy-gate",
    "satisfy-gate-acceptance",
    TESTER,
];

fn text(s: &str) -> Value {
    Value::Str(s.into())
}

fn config_result(mut data: Json) -> Result<RoutingConfig, ControllerError> {
    data["schema_version"] = json!(1);
    routing::parse_routing_config(&data.to_string(), "<test>")
}

fn config(data: Json) -> RoutingConfig {
    config_result(data).unwrap()
}

fn values(source: &str) -> Value {
    loads(source).unwrap()
}

fn config_error(result: Result<RoutingOptions, RoutingOptionsError>) -> ControllerError {
    let RoutingOptionsError::Config(error) = result.unwrap_err() else {
        panic!("expected a routing configuration error");
    };
    assert_eq!(error.kind, ErrorKind::RoutingConfigError);
    error
}

fn evidence<'a>(error: &'a ControllerError, key: &str) -> &'a Value {
    &error
        .evidence
        .iter()
        .find(|(name, _)| name == key)
        .unwrap_or_else(|| panic!("missing evidence {key:?} in {error:?}"))
        .1
}

fn assignment(role: &str, value: &str) -> Vec<(String, String)> {
    vec![(role.into(), value.into())]
}

fn resolve(role: &str, overrides: RouteOverrides) -> ResolvedRoute {
    routing::resolve_route(role, &overrides).unwrap()
}

fn options(overrides: RouteOverrides) -> Result<RoutingOptions, RoutingOptionsError> {
    RoutingOptions::new(RoutingOptions {
        overrides,
        ..Default::default()
    })
}

fn model_and_effort(route: &ResolvedRoute) -> (Option<&str>, Option<&str>) {
    (route.model.as_deref(), route.effort.as_deref())
}

fn field_sources(route: &ResolvedRoute) -> (&str, &str) {
    (&route.model_source, &route.effort_source)
}

#[test]
fn test_the_role_set_is_closed_and_exactly_the_table() {
    let roles: BTreeSet<_> = routing::ROLES.iter().copied().collect();
    let table = routing::ROLE_ROUTES.iter().map(|(role, _)| *role).collect();
    let expected = NAMED_ROLES
        .iter()
        .chain(INHERIT_ROLES)
        .copied()
        .chain(VALIDATORS.map(|(role, _, _)| role))
        .chain([SELF_REVIEW, TESTER])
        .collect();
    assert_eq!(roles, table);
    assert_eq!(roles, expected);
}

#[test]
fn test_the_subagent_tools_name_the_installed_clis_delegation_tools() {
    assert_eq!(routing::SUBAGENT_TOOLS, ["Agent", "Workflow", "Skill"]);
}

#[test]
fn test_every_launchable_command_has_a_role() {
    // The Rust decision module has no launch table yet. These are the Python
    // table's distinct phase and command pairs, since routing ignores version.
    let automatic = [
        ("PLANNING", "milestone-plan"),
        ("AWAITING_LOCAL_PLAN_REVIEW", "review-plan"),
        (
            "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW",
            "record-manual-plan-review",
        ),
        ("AWAITING_EXTERNAL_PLAN_REVIEW", "apply-plan-review"),
        ("REVISING_PLAN", "apply-plan-review"),
        ("__NO_PHASE__", "milestone-plan"),
        ("IMPLEMENTING", "milestone-implement"),
        ("SELF_REVIEWING_IMPLEMENTATION", "milestone-implement"),
        (
            "AWAITING_LOCAL_IMPLEMENTATION_REVIEW",
            "review-implementation",
        ),
        (
            "AWAITING_MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW",
            "record-manual-implementation-review",
        ),
        ("APPLYING_REVIEW_FEEDBACK", "apply-implementation-review"),
    ];
    let selected = BTreeSet::from([
        "milestone-plan",
        "review-plan",
        "record-manual-plan-review",
        "apply-plan-review",
        "milestone-implement",
        "review-implementation",
        "apply-implementation-review",
        "record-manual-implementation-review",
    ]);
    let actual: BTreeSet<_> = routing::ROLE_BY_COMMAND_STEM
        .iter()
        .map(|(stem, _)| *stem)
        .collect();
    assert_eq!(actual, selected);
    for (_, role) in routing::ROLE_BY_COMMAND_STEM {
        assert!(routing::ROLES.contains(role), "{role}");
    }
    for (phase, stem) in automatic {
        let role =
            routing::role_for(&text(phase), &format!("/{stem} wi-1"), &Value::Bool(false)).unwrap();
        assert!(routing::ROLES.contains(&role), "{phase}, {stem}: {role}");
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
            "milestone-implement"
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
        SELF_REVIEW
    );
    for complete in [Value::Bool(true), Value::Bool(false), Value::None] {
        assert_eq!(
            routing::role_for(
                &text("SELF_REVIEWING_IMPLEMENTATION"),
                "/milestone-implement wi-1",
                &complete
            )
            .unwrap(),
            SELF_REVIEW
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
            "__NO_PHASE__",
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
    let error =
        routing::role_for(&text("PLANNING"), "/prepare-review wi-1", &Value::None).unwrap_err();
    assert_eq!(error.class(), "AssertionError");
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
    let roles: BTreeSet<_> = routing::ROLES.iter().copied().collect();
    let mapped: BTreeSet<_> = routing::ADAPTER_ROLE
        .iter()
        .map(|(role, _)| *role)
        .collect();
    assert_eq!(mapped, roles);
    assert_eq!(
        routing::LOCAL_REVIEW_ROLES
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["review-plan", "review-implementation"])
    );
    assert_eq!(
        routing::LOCAL_APPLY_ROLES
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["apply-plan-review", "apply-implementation-review"])
    );
    assert_eq!(
        routing::IMPLEMENT_ROLES,
        ["milestone-implement", SELF_REVIEW]
    );
    for role in routing::ROLES {
        let expected = if *role == TESTER {
            harness::FUNCTIONAL_TESTER
        } else if routing::LOCAL_REVIEW_ROLES.contains(role) {
            harness::LOCAL_REVIEWER
        } else if routing::LOCAL_APPLY_ROLES.contains(role) {
            harness::LOCAL_APPLIER
        } else if routing::IMPLEMENT_ROLES.contains(role) {
            harness::IMPLEMENTER
        } else {
            harness::WORKER
        };
        assert_eq!(routing::adapter_role(role), Some(expected), "{role}");
    }
    for (_, adapter_role) in routing::ADAPTER_ROLE {
        assert!(harness::CLAUDE_CODE.roles.contains(adapter_role));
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
    for (case, source) in [
        ("unparseable", "{not json"),
        ("not an object", "[1]"),
        ("missing schema_version", r#"{"default":{}}"#),
        ("schema_version 2", r#"{"schema_version":2}"#),
        ("schema_version string", r#"{"schema_version":"1"}"#),
        ("schema_version true", r#"{"schema_version":true}"#),
        ("schema_version float", r#"{"schema_version":1.0}"#),
        (
            "unknown top-level key",
            r#"{"schema_version":1,"defaults":{}}"#,
        ),
        (
            "unknown role",
            r#"{"schema_version":1,"roles":{"review-everything":{}}}"#,
        ),
        (
            "unknown field key",
            r#"{"schema_version":1,"default":{"temperature":"1"}}"#,
        ),
        (
            "unknown role field key",
            r#"{"schema_version":1,"roles":{"review-plan":{"x":"y"}}}"#,
        ),
        (
            "default not an object",
            r#"{"schema_version":1,"default":"m"}"#,
        ),
        (
            "roles not an object",
            r#"{"schema_version":1,"roles":["review-plan"]}"#,
        ),
        (
            "role entry not an object",
            r#"{"schema_version":1,"roles":{"review-plan":"m"}}"#,
        ),
        (
            "null value",
            r#"{"schema_version":1,"default":{"model":null}}"#,
        ),
        (
            "empty value",
            r#"{"schema_version":1,"default":{"effort":""}}"#,
        ),
        (
            "non-string value",
            r#"{"schema_version":1,"roles":{"review-plan":{"model":5}}}"#,
        ),
        (
            "option-like value",
            r#"{"schema_version":1,"default":{"model":"--resume"}}"#,
        ),
        (
            "duplicate key",
            r#"{"schema_version":1,"default":{"model":"a","model":"b"}}"#,
        ),
        (
            "duplicate role",
            r#"{"schema_version":1,"roles":{"review-plan":{},"review-plan":{}}}"#,
        ),
    ] {
        let error = routing::parse_routing_config(source, "/cfg.json").expect_err(case);
        assert_eq!(error.kind, ErrorKind::RoutingConfigError, "{case}");
        assert!(error.kind.is_a(ErrorKind::ControllerError), "{case}");
        assert!(error.message.contains("/cfg.json"), "{case}: {error}");
        assert_eq!(evidence(&error, "path"), &text("/cfg.json"), "{case}");
    }
}

#[test]
fn test_the_accepted_pairs_follow_the_registry() {
    let accepted: BTreeMap<_, BTreeSet<_>> = harness::ADAPTERS
        .iter()
        .map(|adapter| {
            let roles = routing::ROLES
                .iter()
                .copied()
                .filter(|role| {
                    adapter
                        .roles
                        .contains(&routing::adapter_role(role).unwrap())
                })
                .collect();
            (adapter.name, roles)
        })
        .collect();
    let codex_roles = routing::LOCAL_REVIEW_ROLES
        .iter()
        .chain(routing::LOCAL_APPLY_ROLES)
        .chain(routing::IMPLEMENT_ROLES)
        .copied()
        .chain([TESTER])
        .collect();
    assert_eq!(
        accepted,
        BTreeMap::from([
            ("claude-code", routing::ROLES.iter().copied().collect()),
            ("codex", codex_roles),
        ])
    );
    for role in routing::ROLES {
        assert_eq!(
            routing::check_role_harness(role, "claude-code").unwrap(),
            "claude-code"
        );
        for adapter in harness::ADAPTERS {
            assert_eq!(
                routing::check_role_harness(role, adapter.name).is_ok(),
                accepted[adapter.name].contains(role),
                "{role}, {}",
                adapter.name
            );
        }
    }
}

#[test]
fn test_a_value_that_is_not_a_registered_name_is_refused() {
    for bad in [
        json!("claude"),
        json!(""),
        json!("-x"),
        json!(5),
        Json::Null,
        json!(["claude-code"]),
        json!("Claude-Code"),
    ] {
        let error = config_result(json!({"roles": {"review-plan": {"harness": bad}}})).unwrap_err();
        assert_eq!(error.kind, ErrorKind::RoutingConfigError);
        assert!(
            error.message.contains("roles.review-plan.harness"),
            "{error}"
        );
        assert!(routing::check_harness(&values(&bad.to_string())).is_err());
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
    assert_eq!(config.default, values(r#"{"model":"m","effort":"e"}"#));
    assert_eq!(
        config.roles.get("review-plan"),
        Some(&values(r#"{"effort":"max"}"#))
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
    for valid in ["claude-code", "codex"] {
        assert_eq!(
            routing::parse_role_harness(&format!("review-plan={valid}")),
            Ok(("review-plan".into(), valid.into()))
        );
    }
    for bad in [
        "review-plan",
        "nobody=claude-code",
        "nobody=codex",
        "milestone-plan=codex",
        "review-plan=claude",
        "review-plan=",
        "review-plan=--resume",
        "review-plan=codex=extra",
    ] {
        assert!(routing::parse_role_harness(bad).is_err(), "{bad}");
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

#[test]
fn test_each_named_role_defaults_to_opus_5_5_at_xhigh() {
    for role in NAMED_ROLES.iter().copied().chain([SELF_REVIEW]) {
        let route = resolve(role, RouteOverrides::default());
        assert_eq!(
            model_and_effort(&route),
            (Some("claude-opus-5-5"), Some("xhigh")),
            "{role}"
        );
        assert_eq!(field_sources(&route), ("default", "default"), "{role}");
    }
    assert_eq!(
        (routing::DEFAULT_MODEL, routing::DEFAULT_EFFORT),
        ("claude-opus-5-5", "xhigh")
    );
}

#[test]
fn test_the_functional_tester_is_sonnet_medium_single_agent_and_overridable() {
    let route = resolve(TESTER, RouteOverrides::default());
    assert_eq!(
        model_and_effort(&route),
        (Some("claude-sonnet-5-5"), Some("medium"))
    );
    assert_eq!(field_sources(&route), ("default", "default"));
    assert!(route.single_agent);
    assert_eq!(route.disallowed_tools(), routing::SUBAGENT_TOOLS);
    assert!(!routing::ROLE_BY_COMMAND_STEM
        .iter()
        .any(|(_, role)| *role == TESTER));

    let by_option = options(RouteOverrides {
        cli_role_models: assignment(TESTER, "haiku"),
        cli_role_efforts: assignment(TESTER, "high"),
        ..Default::default()
    })
    .unwrap()
    .resolve(TESTER)
    .unwrap();
    assert_eq!(model_and_effort(&by_option), (Some("haiku"), Some("high")));
    assert_eq!(field_sources(&by_option), ("role-cli", "role-cli"));

    let by_file = resolve(
        TESTER,
        RouteOverrides {
            config: Some(config(json!({
                "roles": {TESTER: {"model": "m-file"}},
                "default": {"effort": "e-default"}
            }))),
            ..Default::default()
        },
    );
    assert_eq!(
        model_and_effort(&by_file),
        (Some("m-file"), Some("e-default"))
    );
    assert_eq!(field_sources(&by_file), ("config-role", "config-default"));
    assert!(by_file.single_agent);
}

#[test]
fn test_the_validator_roles_have_their_own_single_agent_routes() {
    for (role, model, effort) in VALIDATORS {
        let route = resolve(role, RouteOverrides::default());
        assert_eq!(
            model_and_effort(&route),
            (Some(model), Some(effort)),
            "{role}"
        );
        assert_eq!(field_sources(&route), ("default", "default"), "{role}");
        assert!(route.single_agent, "{role}");
        assert_eq!(route.disallowed_tools(), routing::SUBAGENT_TOOLS, "{role}");
    }
}

#[test]
fn test_each_validator_route_is_overridable_alone() {
    for (index, (role, _, _)) in VALIDATORS.iter().copied().enumerate() {
        let route = resolve(
            role,
            RouteOverrides {
                cli_role_models: assignment(role, "claude-opus-5-5"),
                cli_role_efforts: assignment(role, "xhigh"),
                ..Default::default()
            },
        );
        assert_eq!(
            model_and_effort(&route),
            (Some("claude-opus-5-5"), Some("xhigh")),
            "{role}"
        );
        assert_eq!(field_sources(&route), ("role-cli", "role-cli"), "{role}");
        let (other, model, effort) = VALIDATORS[1 - index];
        let kept = resolve(
            other,
            RouteOverrides {
                cli_role_models: assignment(role, "claude-opus-5-5"),
                ..Default::default()
            },
        );
        assert_eq!(
            model_and_effort(&kept),
            (Some(model), Some(effort)),
            "{other}"
        );
    }
}

#[test]
fn test_the_self_review_role_and_the_review_roles_are_single_agent() {
    for role in routing::ROLES {
        let route = resolve(role, RouteOverrides::default());
        let single_agent = SINGLE_AGENT_ROLES.contains(role);
        assert_eq!(route.single_agent, single_agent, "{role}");
        let tools = if single_agent {
            routing::SUBAGENT_TOOLS
        } else {
            &[]
        };
        assert_eq!(route.disallowed_tools(), tools, "{role}");
    }
}

#[test]
fn test_the_three_unnamed_roles_inherit_both_fields() {
    for role in INHERIT_ROLES {
        let route = resolve(role, RouteOverrides::default());
        assert_eq!(model_and_effort(&route), (None, None), "{role}");
        assert!(!route.single_agent, "{role}");
        assert_eq!(field_sources(&route), ("inherit", "inherit"), "{role}");
    }
}

#[test]
fn test_an_unknown_role_is_refused() {
    assert!(routing::resolve_route("review-everything", &RouteOverrides::default()).is_err());
}

#[test]
fn test_the_record_shape() {
    let record = resolve(
        "review-plan",
        RouteOverrides {
            cli_effort: Some("high".into()),
            ..Default::default()
        },
    )
    .to_record();
    assert_eq!(
        record,
        values(
            r#"{
        "role":"review-plan",
        "model":"claude-opus-5-5",
        "effort":"high",
        "harness":"claude-code",
        "single_agent":true,
        "fresh_session":true,
        "sources":{"model":"default","effort":"cli","harness":"default"}
    }"#
        )
    );
    dumps(&record).unwrap();
}

#[test]
fn test_each_level_beats_every_level_below_it_for_each_field() {
    let levels = ["role-cli", "cli", "config-role", "config-default"];
    for role in ["review-implementation", "milestone-plan"] {
        let builtin = routing::route_for(role).unwrap();
        for field in ["model", "effort"] {
            for (index, level) in levels.into_iter().chain(["builtin"]).enumerate() {
                let mut overrides = RouteOverrides::default();
                if index == 0 {
                    let entries = assignment(role, &format!("{field}-role-cli"));
                    if field == "model" {
                        overrides.cli_role_models = entries;
                    } else {
                        overrides.cli_role_efforts = entries;
                    }
                }
                if index <= 1 {
                    let value = Some(format!("{field}-cli"));
                    if field == "model" {
                        overrides.cli_model = value;
                    } else {
                        overrides.cli_effort = value;
                    }
                }
                if index < levels.len() {
                    let mut data = json!({"default": {field: format!("{field}-config-default")}});
                    if index <= 2 {
                        data["roles"] = json!({role: {field: format!("{field}-config-role")}});
                    }
                    overrides.config = Some(config(data));
                }
                let route = resolve(role, overrides);
                let (actual, source, value, other, other_source, other_builtin) =
                    if field == "model" {
                        (
                            route.model.as_deref(),
                            route.model_source.as_str(),
                            builtin.model,
                            route.effort.as_deref(),
                            route.effort_source.as_str(),
                            builtin.effort,
                        )
                    } else {
                        (
                            route.effort.as_deref(),
                            route.effort_source.as_str(),
                            builtin.effort,
                            route.model.as_deref(),
                            route.model_source.as_str(),
                            builtin.model,
                        )
                    };
                let expected_source = |value: Option<&str>| {
                    if value.is_some() {
                        "default"
                    } else {
                        "inherit"
                    }
                };
                assert_eq!(
                    (other, other_source),
                    (other_builtin, expected_source(other_builtin)),
                    "{role}, {field}, {level}"
                );
                if level == "builtin" {
                    assert_eq!(
                        (actual, source),
                        (value, expected_source(value)),
                        "{role}, {field}"
                    );
                } else {
                    assert_eq!(
                        (actual, source),
                        (Some(format!("{field}-{level}").as_str()), level),
                        "{role}, {field}"
                    );
                }
            }
        }
    }
}

#[test]
fn test_the_fields_resolve_independently() {
    let role = "apply-implementation-review";
    let route = resolve(
        role,
        RouteOverrides {
            cli_role_models: assignment(role, "m-role"),
            config: Some(config(json!({"default": {"effort": "e-default"}}))),
            ..Default::default()
        },
    );
    assert_eq!(
        model_and_effort(&route),
        (Some("m-role"), Some("e-default"))
    );
    assert_eq!(field_sources(&route), ("role-cli", "config-default"));
}

#[test]
fn test_another_roles_entries_never_apply() {
    let route = resolve(
        "review-plan",
        RouteOverrides {
            cli_role_models: assignment("review-implementation", "other"),
            config: Some(config(json!({
                "roles": {"apply-plan-review": {"model": "other", "effort": "other"}}
            }))),
            ..Default::default()
        },
    );
    assert_eq!(
        model_and_effort(&route),
        (Some("claude-opus-5-5"), Some("xhigh"))
    );
    assert_eq!(field_sources(&route), ("default", "default"));
}

#[test]
fn test_a_config_routes_an_inherit_role_explicitly() {
    let route = resolve(
        "milestone-plan",
        RouteOverrides {
            config: Some(config(
                json!({"roles": {"milestone-plan": {"model": "claude-sonnet-5-5"}}}),
            )),
            ..Default::default()
        },
    );
    assert_eq!(model_and_effort(&route), (Some("claude-sonnet-5-5"), None));
    assert_eq!(field_sources(&route), ("config-role", "inherit"));
}

#[test]
fn test_routing_options_resolve_like_resolve_route() {
    let role = "review-plan";
    let overrides = RouteOverrides {
        cli_model: Some("sonnet".into()),
        cli_role_efforts: assignment(role, "low"),
        config: Some(config(json!({"default": {"effort": "medium"}}))),
        ..Default::default()
    };
    assert_eq!(
        options(overrides.clone()).unwrap().resolve(role).unwrap(),
        resolve(role, overrides)
    );
    assert_eq!(
        routing::no_overrides().resolve(role).unwrap(),
        resolve(role, RouteOverrides::default())
    );
}

#[test]
fn test_no_override_at_any_level_changes_single_agent() {
    for &role in routing::ROLES {
        let route = resolve(
            role,
            RouteOverrides {
                cli_model: Some("m".into()),
                cli_effort: Some("e".into()),
                cli_role_models: assignment(role, "rm"),
                cli_role_efforts: assignment(role, "re"),
                config: Some(config(json!({
                    "default": {"model": "dm", "effort": "de"},
                    "roles": {role: {"model": "cm", "effort": "ce"}}
                }))),
                ..Default::default()
            },
        );
        assert_eq!(
            route.single_agent,
            SINGLE_AGENT_ROLES.contains(&role),
            "{role}"
        );
    }
}

#[test]
fn test_no_override_surface_names_single_agent() {
    // Exhaustive patterns check the fields on both override structs.
    let RoutingOptions {
        overrides:
            RouteOverrides {
                cli_model: _,
                cli_effort: _,
                cli_role_models: _,
                cli_role_efforts: _,
                cli_role_harnesses: _,
                config: _,
            },
        config_source: _,
        harness_models: _,
        discovery: _,
    } = RoutingOptions::default();
    for data in [
        json!({"default": {"single_agent": false}}),
        json!({"roles": {"review-plan": {"single_agent": false}}}),
        json!({"single_agent": false}),
    ] {
        let error = config_result(data).unwrap_err();
        assert_eq!(error.kind, ErrorKind::RoutingConfigError);
    }
}

#[test]
fn test_routing_options_refuse_unknown_roles_and_unusable_values() {
    for overrides in [
        RouteOverrides {
            cli_model: Some("".into()),
            ..Default::default()
        },
        RouteOverrides {
            cli_effort: Some("-x".into()),
            ..Default::default()
        },
        RouteOverrides {
            cli_role_models: assignment("nobody", "m"),
            ..Default::default()
        },
        RouteOverrides {
            cli_role_efforts: assignment("review-plan", ""),
            ..Default::default()
        },
    ] {
        let result = options(overrides);
        assert!(
            matches!(result, Err(RoutingOptionsError::Value(_))),
            "{result:?}"
        );
    }
}

fn claude_harnesses_except(excluded: Option<&str>) -> BTreeMap<&'static str, Json> {
    routing::ROLES
        .iter()
        .copied()
        .filter(|role| Some(*role) != excluded)
        .map(|role| (role, json!({"harness":"claude-code"})))
        .collect()
}

#[test]
fn test_claude_code_is_accepted_everywhere_a_route_is_named() {
    let fields = json!({"harness":"claude-code","model":"m","effort":"e"});
    let all = config(json!({"default": fields, "roles": claude_harnesses_except(None)}));
    assert_eq!(all.default, values(&fields.to_string()));
    let Value::Dict(roles) = &all.roles else {
        panic!("expected a roles object");
    };
    assert_eq!(
        roles
            .iter()
            .map(|(role, _)| role.as_str())
            .collect::<BTreeSet<_>>(),
        routing::ROLES.iter().copied().collect()
    );
    let beside = config(json!({"roles": {"review-plan": fields}}));
    assert_eq!(
        beside.roles.get("review-plan"),
        Some(&values(&fields.to_string()))
    );
}

#[test]
fn test_the_codex_tester_is_accepted_at_every_entry_point() {
    assert_eq!(routing::check_role_harness(TESTER, "codex"), Ok("codex"));
    assert_eq!(
        routing::parse_role_harness("functional-tester=codex"),
        Ok((TESTER.into(), "codex".into()))
    );
    let explicit = config(json!({"roles": {TESTER: {"harness": "codex"}}}));
    assert_eq!(
        explicit.roles.get(TESTER).unwrap().get("harness"),
        Some(&text("codex"))
    );
    let fallback = config(json!({"roles": {TESTER: {"fallback": [
        {"harness": "claude-code", "model": "claude-sonnet-5-5"},
        {"harness": "codex", "model": "gpt-6.1-sol"}
    ]}}}));
    assert!(fallback.roles.get(TESTER).is_some());
    let by_default = config(json!({
        "default": {"harness": "codex"},
        "roles": claude_harnesses_except(Some(TESTER))
    }));
    assert_eq!(by_default.default, values(r#"{"harness":"codex"}"#));
}

#[test]
fn test_the_wrap_up_role_accepts_codex_and_the_default_is_unchanged() {
    assert_eq!(
        routing::check_role_harness(SELF_REVIEW, "codex"),
        Ok("codex")
    );
    assert_eq!(
        routing::parse_role_harness(&format!("{SELF_REVIEW}=codex")),
        Ok((SELF_REVIEW.into(), "codex".into()))
    );
    let explicit = config(json!({"roles": {SELF_REVIEW: {"harness": "codex"}}}));
    assert_eq!(
        explicit.roles.get(SELF_REVIEW).unwrap().get("harness"),
        Some(&text("codex"))
    );
    assert_eq!(
        routing::check_role_harness(SELF_REVIEW, "claude-code"),
        Ok("claude-code")
    );
    assert_eq!(
        routing::no_overrides().chain(SELF_REVIEW).unwrap()[0].harness,
        "claude-code"
    );
}

#[test]
fn test_codex_is_refused_in_a_default_and_in_each_kind_of_role() {
    let declared = values(
        r#"["implementer","local-reviewer","local-applier","reviewer","functional-tester"]"#,
    );
    for role in ["milestone-plan", "satisfy-gate"] {
        let error = config_result(json!({"roles": {role: {"harness": "codex"}}})).unwrap_err();
        let adapter_role = routing::adapter_role(role).unwrap();
        let expected = format!(
            "role '{role}' runs as a '{adapter_role}' and harness 'codex' declares only ['implementer', 'local-reviewer', 'local-applier', 'reviewer', 'functional-tester']"
        );
        assert!(error.message.contains(&expected), "{error}");
        assert_eq!(evidence(&error, "role"), &text(role));
        assert_eq!(evidence(&error, "adapter_role"), &text(adapter_role));
        assert_eq!(evidence(&error, "harness"), &text("codex"));
        assert_eq!(evidence(&error, "declared_roles"), &declared);
    }
    let error = config_result(json!({"default": {"harness": "codex"}})).unwrap_err();
    assert!(
        error.message.contains("role 'apply-functional-review'"),
        "{error}"
    );
    assert!(
        error
            .message
            .contains("(and 14 further role(s) the default would apply to)"),
        "{error}"
    );
}

#[test]
fn test_a_default_is_checked_only_against_roles_with_no_harness_of_their_own() {
    let default = json!({"harness": "codex"});
    let accepted = config(json!({"default": default, "roles": claude_harnesses_except(None)}));
    assert_eq!(accepted.default, values(&default.to_string()));
    let error = config_result(json!({
        "default": default,
        "roles": claude_harnesses_except(Some("milestone-plan"))
    }))
    .unwrap_err();
    assert!(error.message.contains("role 'milestone-plan'"), "{error}");
    assert!(!error.message.contains("further"), "{error}");
}

#[test]
fn test_the_settings_section_refuses_with_the_dotted_key_and_refuses_the_entry_whole() {
    for (raw, key) in [
        (
            r#"{"roles":{"milestone-plan":{"model":"m","harness":"codex"}}}"#,
            "routing.roles.milestone-plan.harness",
        ),
        (
            r#"{"default":{"harness":"codex"}}"#,
            "routing.default.harness",
        ),
        (
            r#"{"roles":{"review-plan":{"harness":5}}}"#,
            "routing.roles.review-plan.harness",
        ),
        (
            r#"{"roles":{"review-plan":{"harness":""}}}"#,
            "routing.roles.review-plan.harness",
        ),
        (r#"{"default":{"harness":"-x"}}"#, "routing.default.harness"),
    ] {
        let error = routing::validate_routing_mapping(
            &values(raw),
            "/s.json",
            "routing.",
            false,
            UnknownKeys::Ignore,
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::RoutingConfigError);
        assert_eq!(evidence(&error, "key"), &text(key));
    }
}

#[test]
fn test_each_level_names_its_source_and_the_built_in_is_claude_code() {
    for (role_cli, role, default, source) in [
        (true, true, true, "role-cli"),
        (false, true, true, "config-role"),
        (false, false, true, "config-default"),
        (false, false, false, "default"),
    ] {
        let mut overrides = RouteOverrides::default();
        if role || default {
            let mut data = json!({});
            if role {
                data["roles"] = json!({"review-plan": {"harness": "claude-code"}});
            }
            if default {
                data["default"] = json!({"harness": "claude-code"});
            }
            overrides.config = Some(config(data));
        }
        if role_cli {
            overrides.cli_role_harnesses = assignment("review-plan", "claude-code");
        }
        let route = resolve("review-plan", overrides);
        assert_eq!(
            (route.harness.as_str(), route.harness_source.as_str()),
            ("claude-code", source)
        );
    }
}

mod harness_resolution {
    use super::*;

    #[test]
    fn test_the_fields_resolve_independently() {
        let route = resolve(
            "review-plan",
            RouteOverrides {
                cli_role_models: assignment("review-plan", "m"),
                config: Some(config(json!({
                    "roles": {"review-plan": {"harness": "claude-code", "effort": "e"}}
                }))),
                ..Default::default()
            },
        );
        assert_eq!(
            (
                route.model_source.as_str(),
                route.effort_source.as_str(),
                route.harness_source.as_str()
            ),
            ("role-cli", "config-role", "config-role")
        );
    }
}

fn codex_overrides(role: &str, model: &str, effort: &str) -> RouteOverrides {
    RouteOverrides {
        cli_role_harnesses: assignment(role, "codex"),
        cli_role_models: assignment(role, model),
        cli_role_efforts: assignment(role, effort),
        ..Default::default()
    }
}

#[test]
fn test_the_two_local_review_roles_accept_codex_with_its_own_model_and_effort() {
    for &role in routing::LOCAL_REVIEW_ROLES {
        assert_eq!(
            routing::parse_role_harness(&format!("{role}=codex")),
            Ok((role.into(), "codex".into()))
        );
        let route = options(codex_overrides(role, "gpt-6.1-sol", "high"))
            .unwrap()
            .resolve(role)
            .unwrap();
        assert_eq!(route.harness, "codex");
        assert_eq!(
            model_and_effort(&route),
            (Some("gpt-6.1-sol"), Some("high"))
        );
        let from_config = config(json!({"roles": {
            role: {"harness": "codex", "model": "gpt-6.1-sol", "effort": "xhigh"}
        }}));
        assert_eq!(
            from_config.roles.get(role).unwrap().get("harness"),
            Some(&text("codex"))
        );
    }
}

#[test]
fn test_a_codex_review_route_needs_a_model_and_effort_the_adapter_lists() {
    for role in routing::LOCAL_REVIEW_ROLES {
        for (model, effort) in [("claude-opus-5-5", "high"), ("gpt-6.1-sol", "max")] {
            assert!(
                routing::check_route_values(role, "codex", Some(model), Some(effort), &[]).is_err()
            );
        }
        routing::check_route_values(role, "codex", Some("gpt-6.1-sol"), Some("high"), &[]).unwrap();
        let error = config_error(options(RouteOverrides {
            cli_role_harnesses: assignment(role, "codex"),
            ..Default::default()
        }));
        assert!(error.message.contains("routes the model"), "{error}");
    }
}

#[test]
fn test_a_hand_built_option_set_cannot_hold_an_invalid_pair() {
    for (role, name) in [
        ("milestone-plan", "codex"),
        ("nobody", "claude-code"),
        ("review-plan", "claude"),
    ] {
        let result = options(RouteOverrides {
            cli_role_harnesses: assignment(role, name),
            ..Default::default()
        });
        assert!(
            matches!(result, Err(RoutingOptionsError::Value(_))),
            "{result:?}"
        );
    }
    let route = options(RouteOverrides {
        cli_role_harnesses: assignment("review-plan", "claude-code"),
        ..Default::default()
    })
    .unwrap()
    .resolve("review-plan")
    .unwrap();
    assert_eq!(route.harness_source, "role-cli");
}

#[test]
fn test_load_reads_the_file_and_refuses_an_unreadable_one() {
    let dir = SystemTempRoot.make_dir("workflow-routing-").unwrap();
    let path = dir.join("routing.json");
    let binary = dir.join("binary.json");
    fs::write(
        &path,
        r#"{"schema_version":1,"roles":{"review-plan":{"model":"m"}}}"#,
    )
    .unwrap();
    fs::write(&binary, [0xff, 0xfe, 0x00]).unwrap();

    let loaded = routing::load_routing_config(path.to_str().unwrap());
    let failures = [&dir.join("missing.json"), &dir, &binary]
        .map(|path| routing::load_routing_config(path.to_str().unwrap()));
    fs::remove_dir_all(&dir).unwrap();

    let loaded = loaded.unwrap();
    assert_eq!(loaded.path, path.to_str().unwrap());
    assert_eq!(
        loaded.roles.get("review-plan"),
        Some(&values(r#"{"model":"m"}"#))
    );
    for failure in failures {
        assert_eq!(failure.unwrap_err().kind, ErrorKind::RoutingConfigError);
    }
}

#[test]
fn test_every_declared_model_and_effort_is_accepted() {
    for adapter in harness::ADAPTERS {
        for model in adapter.models {
            routing::check_route_values("review-plan", adapter.name, Some(model), None, &[])
                .unwrap();
        }
        for effort in adapter.efforts {
            routing::check_route_values("review-plan", adapter.name, None, Some(effort), &[])
                .unwrap();
        }
    }
}

#[test]
fn test_none_means_inherit_and_is_never_refused() {
    routing::check_route_values("review-plan", "claude-code", None, None, &[]).unwrap();
}

#[test]
fn test_an_extra_model_is_accepted_for_its_own_harness_only() {
    let extra = [("claude-code".into(), vec!["claude-opus-5-6".into()])];
    let model = Some("claude-opus-5-6");
    routing::check_route_values("review-plan", "claude-code", model, None, &extra).unwrap();
    assert!(routing::check_route_values("review-plan", "codex", model, None, &extra).is_err());
}

#[test]
fn test_a_refusal_names_the_role_harness_field_and_value() {
    for (model, effort, field, value) in [
        (Some("nonsense"), None, "model", "nonsense"),
        (None, Some("ultra"), "effort", "ultra"),
    ] {
        let message =
            routing::check_route_values("apply-plan-review", "claude-code", model, effort, &[])
                .unwrap_err();
        for part in [
            "apply-plan-review",
            "claude-code",
            &format!("the {field} '{value}'"),
        ] {
            assert!(message.contains(part), "{message}");
        }
    }
}

#[test]
fn test_a_bad_model_is_refused_from_every_source_and_names_it() {
    for (overrides, source) in [
        (
            RouteOverrides {
                cli_model: Some("bad".into()),
                ..Default::default()
            },
            "cli",
        ),
        (
            RouteOverrides {
                cli_role_models: assignment("review-plan", "bad"),
                ..Default::default()
            },
            "role-cli",
        ),
        (
            RouteOverrides {
                config: Some(config(json!({"roles": {"review-plan": {"model":"bad"}}}))),
                ..Default::default()
            },
            "config-role",
        ),
        (
            RouteOverrides {
                config: Some(config(json!({"default": {"model":"bad"}}))),
                ..Default::default()
            },
            "config-default",
        ),
    ] {
        let error = config_error(options(overrides));
        assert!(
            error
                .message
                .contains(&format!("model from the {source} value")),
            "{error}"
        );
        assert!(error.message.contains("harness.models"), "{error}");
    }
}

#[test]
fn test_a_bad_effort_is_refused_from_every_source_and_names_it() {
    for (overrides, source) in [
        (
            RouteOverrides {
                cli_effort: Some("bad".into()),
                ..Default::default()
            },
            "cli",
        ),
        (
            RouteOverrides {
                cli_role_efforts: assignment("review-plan", "bad"),
                ..Default::default()
            },
            "role-cli",
        ),
        (
            RouteOverrides {
                config: Some(config(json!({"roles": {"review-plan": {"effort":"bad"}}}))),
                ..Default::default()
            },
            "config-role",
        ),
        (
            RouteOverrides {
                config: Some(config(json!({"default": {"effort":"bad"}}))),
                ..Default::default()
            },
            "config-default",
        ),
    ] {
        let error = config_error(options(overrides));
        assert!(
            error
                .message
                .contains(&format!("effort from the {source} value")),
            "{error}"
        );
    }
}

#[test]
fn test_inherit_is_never_refused() {
    options(RouteOverrides::default()).unwrap();
}

#[test]
fn test_harness_models_extends_the_model_list() {
    let overrides = RouteOverrides {
        cli_model: Some("claude-opus-5-6".into()),
        ..Default::default()
    };
    let extended = RoutingOptions::new(RoutingOptions {
        overrides: overrides.clone(),
        harness_models: vec![("claude-code".into(), vec!["claude-opus-5-6".into()])],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(
        extended.resolve("review-plan").unwrap().model.as_deref(),
        Some("claude-opus-5-6")
    );
    config_error(options(overrides));
    assert!(routing::no_overrides().harness_models.is_empty());
}

#[test]
fn test_a_route_to_a_harness_without_the_builtin_model_names_the_default() {
    let error = config_error(options(RouteOverrides {
        config: Some(config(
            json!({"roles": {"milestone-implement": {"harness": "codex"}}}),
        )),
        ..Default::default()
    }));
    assert!(
        error.message.contains("model from the built-in default"),
        "{error}"
    );
    options(RouteOverrides {
        config: Some(config(json!({"roles": {"milestone-implement": {
            "harness": "codex", "model": "gpt-6.1-sol", "effort": "high"
        }}}))),
        ..Default::default()
    })
    .unwrap();
}

#[test]
fn test_a_harness_only_selection_is_refused_naming_the_claude_model() {
    for entry in [
        json!({"harness":"codex"}),
        json!({"harness":"codex","effort":"high"}),
    ] {
        let error = config_error(options(RouteOverrides {
            config: Some(config(json!({"roles": {TESTER: entry}}))),
            ..Default::default()
        }));
        assert!(error.message.contains(TESTER), "{error}");
        assert!(error.message.contains("claude-sonnet-5-5"), "{error}");
    }
}

#[test]
fn test_a_codex_model_without_an_effort_is_refused_naming_the_claude_effort() {
    let error = config_error(options(RouteOverrides {
        config: Some(config(
            json!({"roles": {TESTER: {"harness": "codex", "model": "gpt-6.1-sol"}}}),
        )),
        ..Default::default()
    }));
    assert!(error.message.contains(TESTER), "{error}");
    assert!(error.message.contains("medium"), "{error}");
}

#[test]
fn test_harness_model_and_effort_resolve_to_a_codex_route() {
    for effort in ["high", "xhigh"] {
        let route = options(codex_overrides(TESTER, "gpt-6.1-sol", effort))
            .unwrap()
            .resolve(TESTER)
            .unwrap();
        assert_eq!(route.harness, "codex");
        assert_eq!(
            model_and_effort(&route),
            (Some("gpt-6.1-sol"), Some(effort))
        );
    }
}

#[test]
fn test_a_claude_only_configuration_resolves_as_before() {
    let route = options(RouteOverrides::default())
        .unwrap()
        .resolve(TESTER)
        .unwrap();
    assert_eq!(route.harness, "claude-code");
    assert_eq!(
        model_and_effort(&route),
        (Some("claude-sonnet-5-5"), Some("medium"))
    );
}

#[test]
fn test_the_record_is_frozen() {
    // The frozen dataclass check applies only to Python.
    let record = ModelDiscovery::new(vec!["a".into()], "not_looked_up", None, None).unwrap();
    assert_eq!(record.models, ["a"]);
}

#[test]
fn test_the_sources_are_the_six_names() {
    assert_eq!(
        routing::DISCOVERY_SOURCES
            .iter()
            .copied()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([
            "cache",
            "discovered",
            "stale",
            "not_looked_up",
            "unavailable",
            "unsupported"
        ])
    );
    assert_eq!(routing::DISCOVERY_SOURCES.len(), 6);
    assert!(ModelDiscovery::new(vec![], "guessed", None, None).is_err());
}

fn discovery(
    models: &[&str],
    source: &str,
    fetched_at: Option<&str>,
    reason: Option<&str>,
) -> ModelDiscovery {
    ModelDiscovery::new(
        models.iter().map(|model| (*model).into()).collect(),
        source,
        fetched_at.map(str::to_owned),
        reason.map(str::to_owned),
    )
    .unwrap()
}

fn discovered_terra() -> ModelDiscovery {
    discovery(
        &["gpt-6.1-terra"],
        "discovered",
        Some("2026-11-16T00:00:00Z"),
        None,
    )
}

fn codex_discovery_options(
    model: &str,
    found: Option<ModelDiscovery>,
    added_models: &[&str],
) -> Result<RoutingOptions, RoutingOptionsError> {
    RoutingOptions::new(RoutingOptions {
        overrides: codex_overrides("review-plan", model, "high"),
        discovery: found
            .into_iter()
            .map(|record| ("codex".into(), record))
            .collect(),
        harness_models: if added_models.is_empty() {
            vec![]
        } else {
            vec![(
                "codex".into(),
                added_models.iter().map(|model| (*model).into()).collect(),
            )]
        },
        ..Default::default()
    })
}

#[test]
fn test_a_discovered_model_passes_and_the_discovery_is_frozen() {
    // The Python test also checks assignment through its read-only mapping wrapper.
    let route = codex_discovery_options("gpt-6.1-terra", Some(discovered_terra()), &[])
        .unwrap()
        .resolve("review-plan")
        .unwrap();
    assert_eq!(route.model.as_deref(), Some("gpt-6.1-terra"));
}

#[test]
fn test_a_pinned_model_passes_with_an_empty_discovery() {
    let empty = discovery(&[], "not_looked_up", None, None);
    codex_discovery_options("gpt-6.1-sol", Some(empty), &[]).unwrap();
    codex_discovery_options("gpt-6.1-sol", None, &[]).unwrap();
}

#[test]
fn test_a_model_in_no_list_is_refused_with_the_three_lists_and_the_evidence() {
    let error = config_error(codex_discovery_options(
        "gpt-6.1-nope",
        Some(discovered_terra()),
        &["added-1"],
    ));
    assert!(error.message.contains(
        "(accepted for codex: declared ['gpt-6.1-sol']; discovered ['gpt-6.1-terra']; added by harness.models ['added-1'])"
    ), "{error}");
    assert!(
        error
            .message
            .ends_with("; add a model the harness accepts with the harness.models setting"),
        "{error}"
    );
    assert_eq!(evidence(&error, "field"), &text("model"));
    assert_eq!(
        evidence(&error, "accepted"),
        &values(
            r#"{
        "declared":["gpt-6.1-sol"],"discovered":["gpt-6.1-terra"],"added":["added-1"]
    }"#
        )
    );
}

#[test]
fn test_the_refusal_text_follows_each_discovery_source() {
    for (found, words) in [
        (
            discovery(&["m1"], "cache", Some("T"), None),
            "discovered ['m1']",
        ),
        (
            discovery(&["m1"], "discovered", Some("T"), None),
            "discovered ['m1']",
        ),
        (discovery(&[], "not_looked_up", None, None), "not looked up"),
        (
            discovery(&[], "unavailable", None, Some("no codex")),
            "unavailable: no codex",
        ),
        (
            discovery(&["m1"], "stale", Some("2026-11-15T00:00:00Z"), None),
            "stale cache from 2026-11-15T00:00:00Z ['m1']",
        ),
    ] {
        let error = config_error(codex_discovery_options("gpt-6.1-nope", Some(found), &[]));
        assert!(
            error
                .message
                .contains(&format!("declared ['gpt-6.1-sol']; {words}; added by")),
            "{error}"
        );
    }
}

#[test]
fn test_a_harness_without_a_lookup_leaves_the_discovery_part_out() {
    let unsupported = discovery(&[], "unsupported", None, Some("none"));
    for found in [vec![], vec![("claude-code".into(), unsupported)]] {
        let error = config_error(RoutingOptions::new(RoutingOptions {
            overrides: RouteOverrides {
                cli_model: Some("nonsense".into()),
                ..Default::default()
            },
            discovery: found,
            harness_models: vec![("claude-code".into(), vec!["x".into()])],
            ..Default::default()
        }));
        for part in [
            "routes the model 'nonsense' to the harness 'claude-code'",
            " (accepted for claude-code: declared [",
            "; added by harness.models ['x'])",
        ] {
            assert!(error.message.contains(part), "{error}");
        }
        assert!(!error.message.contains("not looked up"), "{error}");
        assert!(!error.message.contains("discovered"), "{error}");
    }
}

#[test]
fn test_an_effort_refusal_has_no_accepted_list() {
    let error = config_error(options(codex_overrides(
        "review-plan",
        "gpt-6.1-sol",
        "max",
    )));
    assert_eq!(evidence(&error, "field"), &text("effort"));
    assert!(!error.message.contains("accepted for"), "{error}");
}

#[test]
fn test_every_resolved_route_reaches_the_argv_with_no_session_reuse_flag() {
    let all = |value: &str| {
        routing::ROLES
            .iter()
            .flat_map(|role| assignment(role, value))
            .collect()
    };
    for overrides in [
        RouteOverrides::default(),
        RouteOverrides {
            cli_model: Some("claude-sonnet-5-5".into()),
            cli_effort: Some("low".into()),
            ..Default::default()
        },
        RouteOverrides {
            cli_role_models: all("sonnet"),
            cli_role_efforts: all("max"),
            ..Default::default()
        },
    ] {
        let options = options(overrides).unwrap();
        for role in routing::ROLES {
            let route = options.resolve(role).unwrap();
            let argv = worker::worker_argv(
                "claude",
                "auto",
                route.model.as_deref(),
                route.effort.as_deref(),
                route.disallowed_tools(),
            );
            for flag in [
                "--resume",
                "-r",
                "--continue",
                "-c",
                "--fork-session",
                "--session-id",
            ] {
                assert!(!argv.iter().any(|a| a == flag), "{role}: {flag}");
            }
            for (flag, value) in [("--model", &route.model), ("--effort", &route.effort)] {
                let at = argv.iter().position(|a| a == flag);
                assert_eq!(at.map(|at| &argv[at + 1]), value.as_ref(), "{role}: {flag}");
            }
            if route.single_agent {
                assert_eq!(
                    argv[argv.len() - 2..],
                    ["--disallowedTools", "Agent,Workflow,Skill"],
                    "{role}"
                );
            } else {
                assert!(!argv.iter().any(|a| a == "--disallowedTools"), "{role}");
            }
            assert_eq!(
                argv[1..9],
                [
                    "-p",
                    "--input-format",
                    "stream-json",
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--permission-mode",
                    "auto"
                ]
            );
        }
    }
}
