use workflow_controller::job;
use workflow_controller::route_select::{self, Admission, Hold};
use workflow_controller::routing::{self, RouteOverrides};

#[derive(Debug, PartialEq)]
struct TestHold(bool, Option<f64>);

impl Hold for TestHold {
    fn waitable(&self) -> bool {
        self.0
    }
    fn resume_at(&self) -> Option<f64> {
        self.1
    }
}

#[test]
fn held_provider_is_not_admitted_twice() {
    let route = routing::resolve_route(routing::REVIEW_PLAN, &RouteOverrides::default()).unwrap();
    let mut calls = 0;
    let result = route_select::select(
        &[route.clone(), route],
        |_| None::<String>,
        |_, _| {
            calls += 1;
            Admission::Hold(TestHold(true, Some(12.0)))
        },
    )
    .unwrap();
    assert_eq!(calls, 1);
    assert_eq!(result.outcome, route_select::HELD);
    assert_eq!(result.skipped.len(), 2);
}

#[test]
fn earliest_waitable_hold_wins_and_ties_keep_first() {
    let first = routing::resolve_route(routing::REVIEW_PLAN, &RouteOverrides::default()).unwrap();
    let mut second = first.clone();
    second.harness = "codex".into();
    let result = route_select::select(
        &[first, second],
        |_| None::<String>,
        |_, _provider| Admission::Hold(TestHold(true, Some(10.0))),
    )
    .unwrap();
    assert_eq!(result.hold, Some(TestHold(true, Some(10.0))));
}

#[test]
fn empty_chain_is_unavailable() {
    let result =
        route_select::select::<String, TestHold>(&[], |_| None, |_, _| Admission::Token(None))
            .unwrap();
    assert_eq!(result.outcome, route_select::UNAVAILABLE);
    assert!(result.error.is_none());
}

#[test]
fn unavailable_entries_keep_first_error_and_are_not_admitted() {
    let route = routing::resolve_route(routing::REVIEW_PLAN, &RouteOverrides::default()).unwrap();
    let mut count = 0;
    let result = route_select::select::<_, TestHold>(
        &[route.clone(), route],
        |_| {
            count += 1;
            Some(count)
        },
        |_, _| panic!("unavailable route was admitted"),
    )
    .unwrap();
    assert_eq!(result.outcome, route_select::UNAVAILABLE);
    assert_eq!(result.error, Some(1));
}

#[test]
fn held_route_can_fall_through_to_another_provider() {
    let first = routing::resolve_route(routing::REVIEW_PLAN, &RouteOverrides::default()).unwrap();
    let mut second = first.clone();
    second.harness = "codex".into();
    let result = route_select::select::<String, TestHold>(
        &[first, second],
        |_| None,
        |_, provider| {
            if provider == "claude" {
                Admission::Hold(TestHold(true, Some(5.0)))
            } else {
                Admission::Token(Some("token".into()))
            }
        },
    )
    .unwrap();
    assert_eq!(result.position, Some(1));
    assert_eq!(result.token.as_deref(), Some("token"));
}

fn entry(harness: &str, model: &str) -> routing::ResolvedRoute {
    let mut route =
        routing::resolve_route(routing::REVIEW_PLAN, &RouteOverrides::default()).unwrap();
    route.harness = harness.into();
    route.model = Some(model.into());
    route
}

fn run(
    chain: &[routing::ResolvedRoute],
    holds: &[(&str, TestHold)],
    bad: &[&str],
    token: Option<&str>,
) -> (
    route_select::Selection<String, TestHold>,
    Vec<(String, String)>,
) {
    let mut calls = Vec::new();
    let result = route_select::select(
        chain,
        |r| {
            let model = r.model.as_deref().unwrap();
            bad.contains(&model).then(|| format!("no launcher {model}"))
        },
        |r, provider| {
            calls.push((r.model.clone().unwrap(), provider.to_string()));
            match holds.iter().find(|(p, _)| *p == provider) {
                Some((_, hold)) => Admission::Hold(TestHold(hold.0, hold.1)),
                None => Admission::Token(token.map(str::to_string)),
            }
        },
    )
    .unwrap();
    (result, calls)
}

#[test]
fn test_a_one_entry_chain_is_chosen_at_position_zero() {
    let (s, calls) = run(
        &[entry("claude-code", "claude-sonnet-5-5")],
        &[],
        &[],
        Some("tok"),
    );
    assert_eq!(
        (s.outcome, s.position, s.skipped, s.token.as_deref()),
        (route_select::CHOSEN, Some(0), vec![], Some("tok"))
    );
    assert_eq!(calls, [("claude-sonnet-5-5".into(), "claude".into())]);
}
#[test]
fn test_the_first_admitted_entry_is_chosen_and_later_ones_are_not_probed() {
    let (s, calls) = run(
        &[entry("claude-code", "a"), entry("codex", "b")],
        &[],
        &[],
        Some("tok"),
    );
    assert_eq!(s.position, Some(0));
    assert_eq!(calls, [("a".into(), "claude".into())]);
}
#[test]
fn test_a_held_provider_falls_to_an_entry_of_another_provider() {
    let (s, calls) = run(
        &[entry("claude-code", "a"), entry("codex", "b")],
        &[("claude", TestHold(true, Some(100.0)))],
        &[],
        Some("tok"),
    );
    assert_eq!(
        (s.outcome, s.position, s.route.unwrap().model),
        (route_select::CHOSEN, Some(1), Some("b".into()))
    );
    assert_eq!(
        s.skipped,
        [(0, "claude-code".into(), route_select::CAUSE_USAGE_HELD)]
    );
    assert_eq!(
        calls,
        [("a".into(), "claude".into()), ("b".into(), "codex".into())]
    );
}
#[test]
fn test_a_later_entry_of_a_held_provider_is_skipped_without_an_admission() {
    let (s, calls) = run(
        &[entry("claude-code", "a"), entry("claude-code", "b")],
        &[("claude", TestHold(true, Some(100.0)))],
        &[],
        Some("tok"),
    );
    assert_eq!(s.outcome, route_select::HELD);
    assert_eq!(calls, [("a".into(), "claude".into())]);
    assert_eq!(
        s.skipped.iter().map(|x| x.2).collect::<Vec<_>>(),
        [route_select::CAUSE_USAGE_HELD; 2]
    );
}
#[test]
fn test_an_unavailable_launcher_is_skipped_with_no_admission() {
    let (s, calls) = run(
        &[entry("claude-code", "a"), entry("claude-code", "b")],
        &[],
        &["a"],
        Some("tok"),
    );
    assert_eq!(
        (s.position, s.skipped),
        (
            Some(1),
            vec![(
                0,
                "claude-code".into(),
                route_select::CAUSE_LAUNCHER_UNAVAILABLE
            )]
        )
    );
    assert_eq!(calls, [("b".into(), "claude".into())]);
}
#[test]
fn test_every_launcher_unavailable_carries_the_first_error() {
    let (s, calls) = run(
        &[entry("claude-code", "a"), entry("claude-code", "b")],
        &[],
        &["a", "b"],
        Some("tok"),
    );
    assert_eq!(s.outcome, route_select::UNAVAILABLE);
    assert_eq!(s.error.as_deref(), Some("no launcher a"));
    assert!(calls.is_empty());
}
#[test]
fn test_a_mix_of_unavailable_and_held_reports_the_hold() {
    let (s, _) = run(
        &[
            entry("claude-code", "a"),
            entry("claude-code", "b"),
            entry("claude-code", "c"),
        ],
        &[("claude", TestHold(true, Some(300.0)))],
        &["a", "c"],
        Some("tok"),
    );
    assert_eq!(s.outcome, route_select::HELD);
    assert_eq!(s.hold, Some(TestHold(true, Some(300.0))));
    assert_eq!(
        s.skipped.iter().map(|x| x.2).collect::<Vec<_>>(),
        [
            route_select::CAUSE_LAUNCHER_UNAVAILABLE,
            route_select::CAUSE_USAGE_HELD,
            route_select::CAUSE_LAUNCHER_UNAVAILABLE
        ]
    );
}
#[test]
fn test_a_disabled_budget_chooses_the_first_available_entry_with_no_token() {
    let (s, _) = run(
        &[entry("claude-code", "a"), entry("claude-code", "b")],
        &[],
        &["a"],
        None,
    );
    assert_eq!(
        (s.outcome, s.position, s.token),
        (route_select::CHOSEN, Some(1), None)
    );
}
#[test]
fn test_an_unknown_harness_raises_the_registrys_error() {
    let actual = route_select::usage_provider("nope").unwrap_err();
    let registry_error = workflow_controller::harness::get("nope").unwrap_err();
    assert_eq!(
        actual.kind,
        workflow_controller::errors::ErrorKind::UnknownHarnessError
    );
    assert_eq!(actual.message, registry_error.message);
    assert_eq!(actual.evidence, registry_error.evidence);
}

#[derive(Debug, PartialEq)]
struct NamedHold(&'static str, bool, Option<f64>);
impl Hold for NamedHold {
    fn waitable(&self) -> bool {
        self.1
    }
    fn resume_at(&self) -> Option<f64> {
        self.2
    }
}
fn two_holds(a: NamedHold, b: NamedHold) -> NamedHold {
    let mut holds = vec![a, b].into_iter();
    route_select::select::<String, _>(
        &[entry("claude-code", "a"), entry("codex", "b")],
        |_| None,
        |_, _| Admission::Hold(holds.next().unwrap()),
    )
    .unwrap()
    .hold
    .unwrap()
}
#[test]
fn test_every_entry_held_reports_the_earliest_waitable_hold() {
    assert_eq!(
        two_holds(
            NamedHold("late", true, Some(900.0)),
            NamedHold("early", true, Some(300.0))
        )
        .0,
        "early"
    );
}
#[test]
fn test_only_caps_report_the_first_hold() {
    assert_eq!(
        two_holds(
            NamedHold("first", false, None),
            NamedHold("second", false, None)
        )
        .0,
        "first"
    );
}
#[test]
fn test_a_waitable_hold_beats_a_cap() {
    assert_eq!(
        two_holds(
            NamedHold("cap", false, None),
            NamedHold("timed", true, Some(500.0))
        )
        .0,
        "timed"
    );
}
#[test]
fn test_equal_resume_times_report_the_earlier_position() {
    assert_eq!(
        two_holds(
            NamedHold("one", true, Some(300.0)),
            NamedHold("two", true, Some(300.0))
        )
        .0,
        "one"
    );
}
#[test]
fn test_a_waitable_hold_without_a_resume_is_not_waitable() {
    assert_eq!(
        two_holds(
            NamedHold("odd", true, None),
            NamedHold("timed", true, Some(900.0))
        )
        .0,
        "timed"
    );
}

#[test]
fn test_a_chosen_entrys_family_is_in_the_worker_families() {
    use workflow_controller::{harness, value::loads};

    let section = loads(
        r#"{
        "default":{"model":"claude-sonnet-5-5"},
        "roles":{"milestone-implement":{
            "model":"claude-sonnet-5-5",
            "fallback":[{"harness":"codex","model":"claude-sonnet-5-5"}]
        }}
    }"#,
    )
    .unwrap();
    let (config, _) =
        routing::validate_routing_mapping(&section, "t", "", false, routing::UnknownKeys::Ignore)
            .unwrap();
    let options = routing::RoutingOptions::new(routing::RoutingOptions {
        overrides: RouteOverrides {
            config: Some(config),
            ..Default::default()
        },
        harness_models: vec![("codex".into(), vec!["claude-sonnet-5-5".into()])],
        ..Default::default()
    })
    .unwrap();
    let chain = options.chain("milestone-implement").unwrap();
    assert_eq!(chain.len(), 2);

    let held = [("claude", TestHold(true, Some(1.0)))];
    // Check both routed families directly while review_mode is unavailable.
    for (holds, position, family) in [(&[][..], 0, "anthropic"), (&held[..], 1, "openai")] {
        let (selection, _) = run(&chain, holds, &[], Some("tok"));
        assert_eq!(selection.outcome, route_select::CHOSEN);
        assert_eq!(selection.position, Some(position));
        let route = selection.route.unwrap();
        assert_eq!(route, chain[position]);
        assert_eq!(harness::get(&route.harness).unwrap().family, family);
    }
}

#[test]
fn test_an_entry_undeclared_for_the_role_is_skipped_by_the_probe() {
    let claude =
        routing::resolve_route(routing::MILESTONE_PLAN, &RouteOverrides::default()).unwrap();
    let mut codex = claude.clone();
    codex.harness = "codex".into();
    // The job's own probe, as a step gives it to the walk.
    let selected = route_select::select::<_, TestHold>(
        &[codex, claude],
        |route| job::launcher_error(route).unwrap(),
        |_, _| Admission::Token(None),
    )
    .unwrap();
    assert_eq!(selected.route.unwrap().harness, "claude-code");
    assert_eq!(
        selected.skipped,
        [(0, "codex".into(), route_select::CAUSE_LAUNCHER_UNAVAILABLE)]
    );
}
