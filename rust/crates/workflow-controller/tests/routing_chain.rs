use std::io::Write;

use workflow_controller::{
    errors::{ControllerError, ErrorKind},
    harness, review_mode,
    routing::{self, RouteOverrides, RoutingOptions, RoutingOptionsError, UnknownKeys},
    settings,
    value::{loads, Value},
};
use workflow_core::temp::{SystemTempRoot, TempRoot};

fn parse(entry: &str) -> routing::RoutingConfig {
    routing::parse_routing_config(
        &format!(r#"{{"schema_version":1,"roles":{{"review-plan":{entry}}}}}"#),
        "r.json",
    )
    .unwrap()
}
fn options(config: routing::RoutingConfig) -> RoutingOptions {
    RoutingOptions::new(configured(config)).unwrap()
}

fn configured(config: routing::RoutingConfig) -> RoutingOptions {
    RoutingOptions {
        overrides: RouteOverrides {
            config: Some(config),
            ..Default::default()
        },
        ..Default::default()
    }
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
    let err = routing::parse_routing_config(r#"{"schema_version":1,"roles":{"review-plan":{"fallback":[{"harness":"claude-code","model":"claude-sonnet-5-5"},{"harness":"claude-code","model":"claude-sonnet-5-5"}]}}}"#, "r.json").unwrap_err();
    assert!(err.message.contains("fallback[2]"));
    assert!(err.message.contains("repeats"));
    assert!(err.evidence.contains(&("entry".into(), Value::int(2))));
}

// The lane configuration used by the Python routing tests.
const LANE: &str = r#"{
  "schema_version": 1,
  "default": {"model": "claude-sonnet-5-5", "effort": "medium"},
  "roles": {
    "review-plan": {"model": "claude-opus-5-5", "effort": "medium"},
    "review-implementation": {"model": "claude-opus-5-5", "effort": "medium"},
    "milestone-implement-self-review": {"model": "claude-opus-5-5", "effort": "high"},
    "milestone-implement": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "apply-plan-review": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "apply-implementation-review": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "apply-functional-review": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "apply-pr-review": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "satisfy-gate": {"model": "claude-haiku-5-5", "effort": "high"},
    "satisfy-gate-acceptance": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "functional-tester": {"model": "claude-sonnet-5-5", "effort": "medium"},
    "record-manual-plan-review": {"model": "claude-haiku-5-5", "effort": "high"},
    "record-manual-implementation-review": {"model": "claude-haiku-5-5", "effort": "high"}
  }
}"#;

fn lane_config() -> routing::RoutingConfig {
    let (path, mut file) = SystemTempRoot
        .make_file(None, "workflow-lane-", ".json")
        .unwrap();
    file.write_all(LANE.as_bytes()).unwrap();
    drop(file);
    let config = routing::load_routing_config(path.to_str().unwrap());
    std::fs::remove_file(path).unwrap();
    config.unwrap()
}

#[test]
fn test_the_builtin_table_and_the_lane_fixture_pass_for_every_role() {
    RoutingOptions::new(RoutingOptions::default()).unwrap();
    options(lane_config());
}

#[test]
fn test_a_chainless_routing_has_one_entry_equal_to_resolve() {
    let lane = lane_config();
    assert_eq!(lane.chains, Value::Dict(vec![]));
    for opts in [routing::no_overrides(), options(lane)] {
        for role in routing::ROLES {
            let chain = opts.chain(role).unwrap();
            assert_eq!(chain, [opts.resolve(role).unwrap()], "{role}");
            // Worker family aggregation belongs to the Python review_mode module.
            assert_eq!(
                harness::get(&chain[0].harness).unwrap().family,
                "anthropic",
                "{role}"
            );
        }
    }
}

#[test]
fn test_a_two_family_chain_loads_with_a_second_worker_harness() {
    let config = parse(r#"{"fallback":[{"harness":"codex","model":"claude-sonnet-5-5"}]}"#);
    let opts = RoutingOptions::new(RoutingOptions {
        harness_models: vec![("codex".into(), vec!["claude-sonnet-5-5".into()])],
        ..configured(config)
    })
    .unwrap();
    let chain = opts.chain(routing::REVIEW_PLAN).unwrap();
    assert_eq!(
        chain
            .iter()
            .map(|route| route.harness.as_str())
            .collect::<Vec<_>>(),
        ["claude-code", "codex"]
    );
    assert_eq!(
        chain
            .iter()
            .map(|route| harness::get(&route.harness).unwrap().family)
            .collect::<Vec<_>>(),
        ["anthropic", "openai"]
    );
}

fn config_error(options: RoutingOptions) -> ControllerError {
    let RoutingOptionsError::Config(error) = RoutingOptions::new(options).unwrap_err() else {
        panic!("expected a routing configuration error");
    };
    assert_eq!(error.kind, ErrorKind::RoutingConfigError);
    error
}

#[test]
fn test_a_model_or_effort_the_harness_does_not_declare_is_refused_naming_the_entry() {
    for (entry, word) in [
        (r#"{"harness":"claude-code","model":"gpt-9"}"#, "gpt-9"),
        (
            r#"{"harness":"claude-code","model":"claude-sonnet-5-5","effort":"turbo"}"#,
            "turbo",
        ),
    ] {
        let config = parse(&format!(
            r#"{{"fallback":[
            {{"harness":"claude-code","model":"claude-sonnet-5-5"}},
            {entry},
            {{"harness":"claude-code","model":"claude-sonnet-5-5","effort":"low"}}
        ]}}"#
        ));
        let error = config_error(configured(config));
        assert!(error.message.contains(word), "{error}");
        assert!(error.message.contains("fallback entry 2"), "{error}");
        assert!(
            error
                .evidence
                .contains(&("role".into(), Value::Str(routing::REVIEW_PLAN.into()))),
            "{error:?}"
        );
        assert!(
            error.evidence.contains(&("entry".into(), Value::int(2))),
            "{error:?}"
        );
    }
}

#[test]
fn test_harness_models_accepts_the_model_again() {
    let config = parse(r#"{"fallback":[{"harness":"claude-code","model":"gpt-9"}]}"#);
    let opts = configured(config);
    let error = config_error(opts.clone());
    assert!(error.message.contains("harness.models"), "{error}");
    let opts = RoutingOptions::new(RoutingOptions {
        harness_models: vec![("claude-code".into(), vec!["gpt-9".into()])],
        ..opts
    })
    .unwrap();
    assert_eq!(
        opts.chain(routing::REVIEW_PLAN).unwrap()[1]
            .model
            .as_deref(),
        Some("gpt-9")
    );
}

#[test]
fn test_the_settings_section_refuses_an_unknown_key_with_the_dotted_key() {
    for (location, section) in [
        (
            "fallback[1].speed",
            r#"{"roles":{"review-plan":{"fallback":[{"harness":"claude-code","model":"claude-sonnet-5-5","speed":"fast"}]}}}"#,
        ),
        (
            "default.fallback",
            r#"{"default":{"fallback":[{"harness":"claude-code","model":"claude-sonnet-5-5"}]}}"#,
        ),
    ] {
        let error = routing::validate_routing_mapping(
            &loads(section).unwrap(),
            "s",
            "routing.",
            false,
            UnknownKeys::Ignore,
        )
        .unwrap_err();
        assert_eq!(error.kind, ErrorKind::RoutingConfigError);
        let Some((_, Value::Str(key))) = error.evidence.iter().find(|(name, _)| name == "key")
        else {
            panic!("expected dotted key evidence in {error:?}");
        };
        assert!(key.starts_with("routing."), "{error:?}");
        assert!(key.contains(location), "{error:?}");
    }
}

#[test]
fn test_the_chain_loads_with_no_warning_and_clean_keeps_it() {
    let dir = SystemTempRoot.make_dir("workflow-chain-").unwrap();
    let path = dir.join("settings.json");
    // Only a file that was filled has nothing for `clean` to add.
    settings::fill(&path).unwrap();
    let mut data: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    data["routing"] = serde_json::json!({"roles": {"review-plan": {
        "model": "claude-opus-5-5",
        "effort": "medium",
        "fallback": [{"harness": "claude-code", "model": "claude-sonnet-5-5"}]
    }}});
    std::fs::write(&path, serde_json::to_string_pretty(&data).unwrap()).unwrap();
    let loaded = settings::load(&path).unwrap();
    let before = std::fs::read(&path).unwrap();
    let cleaned = settings::clean(&path);
    let after = std::fs::read(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    assert!(loaded.unknown.is_empty(), "{:?}", loaded.unknown);
    let opts = options(loaded.routing_config.unwrap());
    assert_eq!(opts.chain(routing::REVIEW_PLAN).unwrap().len(), 2);
    let (_, removed) = cleaned.unwrap();
    assert!(removed.is_empty(), "{removed:?}");
    assert_eq!(before, after);
}

#[test]
fn test_a_chain_of_the_plan_role_is_not_named_for_the_implementation_stage() {
    let config =
        parse(r#"{"fallback":[{"harness":"codex","model":"gpt-6.1-sol","effort":"high"}]}"#);
    let reason = review_mode::mixed_lane_reason(
        &options(config),
        Some("codex"),
        review_mode::Stage::Implementation,
    )
    .unwrap();
    assert!(!reason.contains("falls back"), "{reason}");
    assert!(reason.contains("that pair is distinct"), "{reason}");
}
