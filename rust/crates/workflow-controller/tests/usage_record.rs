#[path = "fixtures/claude_results.rs"]
mod fixtures;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::process::{Command, Stdio};
use std::{fs, slice};

use fixtures::{claude_results, claude_streams, field, list, TWO_RESULTS};
use workflow_controller::parity_ops::respond;
use workflow_controller::routing::{DEFAULT_MODEL, ROLE_ROUTES};
use workflow_controller::usage_record::{self as ur, DERIVED, GROUPS, REPORTED, UNKNOWN};
use workflow_controller::value::{dumps, dumps_with, loads, DumpOptions, Value};
use workflow_controller::worker_stream::session_telemetry;
use workflow_core::temp::{SystemTempRoot, TempRoot};

const OPUS_HIGH: &str = "stream_opus_high_run6.jsonl";
const TABLE: &str = r#"{"version": 7, "currency": "USD",
    "models": {"m": {"input": 1.0, "cache_read": 0.1, "cache_write": 2.0, "output": 10.0}}}"#;

const EXCERPT: &str = r#"
{"type":"session_meta","payload":{"source":"exec","model_provider":"openai"}}
{"type":"event_msg","payload":{"type":"task_started"}}
{"type":"turn_context","payload":{}}
{"type":"response_item","payload":{"type":"message"}}
{"type":"token_usage_record","payload":{"usage":{"input_tokens":10436,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0,"total_tokens":10441}}}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10436,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":5,"reasoning_output_tokens":0,"total_tokens":10441}}}}
{"type":"event_msg","payload":{"type":"task_complete"}}
{"type":"event_msg","payload":{"type":"task_complete"}}
"#;

const MULTI: &str = r#"{"_derived_note":"DERIVED sample, not a capture"}
{"type":"session_meta","payload":{"source":"exec","model_provider":"openai"},"rollout":"root1"}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5000,"cached_input_tokens":1000,"cache_write_input_tokens":0,"output_tokens":100,"reasoning_output_tokens":40,"total_tokens":5100}}},"rollout":"root1"}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10436,"cached_input_tokens":4000,"cache_write_input_tokens":0,"output_tokens":205,"reasoning_output_tokens":60,"total_tokens":10641}}},"rollout":"root1"}
{"type":"session_meta","payload":{"source":"exec","model_provider":"openai"},"rollout":"root2"}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":8000,"cached_input_tokens":2000,"cache_write_input_tokens":0,"output_tokens":300,"reasoning_output_tokens":100,"total_tokens":8300}}},"rollout":"root2"}
{"type":"session_meta","payload":{"source":{"subagent":{"thread_spawn":{"parent_thread_id":"<redacted>"}}}},"rollout":"sub1"}
{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":3000,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":100,"reasoning_output_tokens":10,"total_tokens":3100}}},"rollout":"sub1"}
"#;

fn text(value: &str) -> Value {
    Value::Str(value.into())
}

fn claude(results: &[Value], table: &Value) -> Value {
    ur::from_claude_results(results, &Value::None, table)
        .unwrap()
        .to_dict()
}

fn codex(rollouts: &[Value], model: &str, table: &Value) -> Value {
    ur::from_codex_rollouts(rollouts, &text(model), &Value::None, table)
        .unwrap()
        .to_dict()
}

fn events(jsonl: &str) -> impl Iterator<Item = Value> + '_ {
    jsonl
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| loads(line).unwrap())
}

fn excerpt() -> Value {
    ur::parse_rollout(&events(EXCERPT).collect::<Vec<_>>())
}

fn root_rollout(
    input: i64,
    cache_read: i64,
    cache_write: i64,
    output: i64,
    reasoning: i64,
) -> Value {
    loads(&format!(
        r#"{{"subagent": false, "usage": {{"input_tokens": {input}, "cached_input_tokens": {cache_read},
            "cache_write_input_tokens": {cache_write}, "output_tokens": {output},
            "reasoning_output_tokens": {reasoning}, "total_tokens": {}}}}}"#,
        input + output,
    ))
    .unwrap()
}

fn strip_reasoning(result: &mut Value) {
    let Value::Dict(event) = result else {
        panic!("expected result event");
    };
    let (_, Value::Dict(usage)) = event.iter_mut().find(|(name, _)| name == "usage").unwrap()
    else {
        panic!("expected usage object");
    };
    let details = usage
        .iter()
        .position(|(name, _)| name == "output_tokens_details")
        .unwrap();
    usage.remove(details);
}

fn fields<'a, const N: usize>(value: &'a Value, names: [&str; N]) -> [&'a Value; N] {
    names.map(|name| field(value, name))
}

#[track_caller]
fn assert_quality(record: &Value, source: &str) {
    let Value::Dict(quality) = field(record, "quality") else {
        panic!("expected quality object");
    };
    assert!(!quality.is_empty());
    assert!(
        quality.iter().all(|(_, v)| *v == text(source)),
        "{quality:?}"
    );
}

#[track_caller]
fn number(value: &Value) -> f64 {
    match value {
        Value::Int(n) => n.parse().unwrap(),
        Value::Float(n) => *n,
        _ => panic!("expected a number, got {value:?}"),
    }
}

#[track_caller]
fn assert_almost_equal(actual: &Value, expected: f64, places: i32) {
    let actual = number(actual);
    assert!(
        (actual - expected).abs() < 0.5 * 10_f64.powi(-places),
        "{actual} != {expected}"
    );
}

#[test]
fn test_a_record_per_captured_stream_equals_the_telemetry_block() {
    let streams = claude_streams();
    assert!(streams.len() >= 3);
    for (name, results) in streams {
        let results = list(results);
        let block = session_telemetry(results).unwrap();
        let record = claude(results, &Value::None);
        for (group, telemetry) in [
            ("input", "tokens.input"),
            ("cache_read", "tokens.cache_read"),
            ("cache_write", "tokens.cache_creation"),
            ("output", "tokens.output"),
            ("turns", "turns"),
            ("wall_ms", "duration_ms"),
            ("cost", "cost_usd"),
        ] {
            assert_eq!(
                field(&record, group),
                field(&block, telemetry),
                "{name}: {group}"
            );
        }
        let source = if *field(&block, "cost_usd") == Value::None {
            UNKNOWN
        } else {
            REPORTED
        };
        assert_eq!(field(&record, "cost_source"), &text(source), "{name}");
    }
}

#[test]
fn test_reasoning_is_the_thinking_tokens_field() {
    let record = claude(claude_results(OPUS_HIGH), &Value::None);
    assert_eq!(
        fields(&record, ["reasoning", "output"]),
        [&Value::int(211), &Value::int(716)]
    );
    assert_eq!(field(&record, "quality.reasoning"), &text(REPORTED));
    let two = claude(claude_results(TWO_RESULTS), &Value::None);
    assert_eq!(field(&two, "reasoning"), &Value::int(45729 + 1426));
}

#[test]
fn test_absent_reasoning_is_unknown_and_the_block_is_unchanged() {
    let results = claude_results(OPUS_HIGH);
    let sorted = |block| dumps_with(&block, &DumpOptions::SORTED).unwrap();
    let before = sorted(session_telemetry(results).unwrap());
    let mut stripped = results.to_vec();
    stripped.iter_mut().for_each(strip_reasoning);

    let record = claude(&stripped, &Value::None);
    assert_eq!(field(&record, "reasoning"), &Value::None);
    assert_eq!(field(&record, "quality.reasoning"), &text(UNKNOWN));
    let block = session_telemetry(results).unwrap();
    assert!(!dumps(field(&block, "tokens"))
        .unwrap()
        .contains("reasoning"));
    assert_eq!(sorted(block), before);
}

#[test]
fn test_partly_reported_reasoning_is_unknown_and_the_other_figures_are_unchanged() {
    let results = claude_results(TWO_RESULTS);
    let full = claude(results, &Value::None);
    assert_ne!(field(&full, "reasoning"), &Value::None);
    let mut mixed = results.to_vec();
    strip_reasoning(&mut mixed[0]);

    let record = claude(&mixed, &Value::None);
    assert_eq!(field(&record, "reasoning"), &Value::None);
    assert_eq!(field(&record, "quality.reasoning"), &text(UNKNOWN));
    let groups = ["input", "cache_read", "cache_write", "output"];
    assert_eq!(fields(&record, groups), fields(&full, groups));
    assert_eq!(ur::reasoning_tokens(&mixed).unwrap(), Value::None);
    assert_eq!(
        &ur::reasoning_tokens(results).unwrap(),
        field(&full, "reasoning")
    );
}

#[test]
fn test_a_stream_with_no_result_invents_nothing() {
    let record = claude(&[], &Value::None);
    assert_eq!(fields(&record, GROUPS), [&Value::None; GROUPS.len()]);
    assert_quality(&record, UNKNOWN);
    assert_eq!(field(&record, "cost"), &Value::None);
    assert_eq!(field(&record, "cost_source"), &text(UNKNOWN));
}

#[test]
fn test_the_model_comes_from_the_single_model_usage_key() {
    let record = claude(claude_results(OPUS_HIGH), &Value::None);
    assert_eq!(
        fields(&record, ["harness", "provider", "model"]),
        [
            &text("claude-code"),
            &text("anthropic"),
            &text("claude-opus-5-5")
        ]
    );
}

#[test]
fn test_rebuilt_identically_from_the_same_stream() {
    let results = claude_results(TWO_RESULTS);
    assert_eq!(claude(results, &Value::None), claude(results, &Value::None));
}

#[test]
fn test_the_captured_excerpt_gives_derived_figures() {
    let record = codex(&[excerpt()], "m", &loads(TABLE).unwrap());
    assert_eq!(
        fields(&record, GROUPS),
        [10436, 0, 0, 5, 0].map(Value::int).each_ref()
    );
    assert_quality(&record, DERIVED);
    assert_eq!(
        fields(&record, ["harness", "provider"]),
        [&text("codex"), &text("openai")]
    );
    assert_almost_equal(field(&record, "cost"), 10436.0 + 5.0 * 10.0, 7);
    assert_eq!(field(&record, "cost_source"), &text(DERIVED));
}

#[test]
fn test_a_rollout_that_is_not_a_mapping_is_skipped() {
    let good = excerpt();
    let table = loads(TABLE).unwrap();
    let expected = codex(slice::from_ref(&good), "m", &table);
    let record = codex(
        &[Value::None, text("junk"), good, Value::int(7)],
        "m",
        &table,
    );
    assert_eq!(record, expected);
}

#[test]
fn test_a_rollout_without_token_count_gives_all_unknown() {
    let event = loads(r#"{"type": "session_meta", "payload": {"source": "exec"}}"#).unwrap();
    let record = codex(&[ur::parse_rollout(&[event])], "m", &loads(TABLE).unwrap());
    assert_eq!(fields(&record, GROUPS), [&Value::None; GROUPS.len()]);
    assert_quality(&record, UNKNOWN);
    assert_eq!(field(&record, "cost"), &Value::None);
}

#[test]
fn test_the_multi_rollout_sample_sums_roots_and_keeps_the_subagent_apart() {
    assert!(MULTI.lines().next().unwrap().contains("DERIVED"));
    let mut groups = BTreeMap::<String, Vec<Value>>::new();
    for event in events(MULTI) {
        if let Some(Value::Str(label)) = event.get("rollout") {
            groups.entry(label.clone()).or_default().push(event);
        }
    }
    let rollouts: Vec<_> = groups
        .values()
        .map(|events| ur::parse_rollout(events))
        .collect();
    let mut subagents: Vec<_> = rollouts
        .iter()
        .map(|rollout| {
            let Value::Bool(subagent) = field(rollout, "subagent") else {
                panic!("expected boolean subagent flag");
            };
            *subagent
        })
        .collect();
    subagents.sort_unstable();
    assert_eq!(subagents, [false, false, true]);

    let record = codex(&rollouts, "m", &loads(TABLE).unwrap());
    assert_eq!(
        fields(&record, GROUPS),
        [12436, 6000, 0, 505, 160].map(Value::int).each_ref()
    );
    assert_eq!(field(&record, "subagent_total_tokens"), &Value::int(3100));
    assert_almost_equal(
        field(&record, "cost"),
        12436.0 + 6000.0 * 0.1 + 505.0 * 10.0,
        7,
    );
}

#[test]
fn test_a_positive_cache_write_keeps_the_figure_and_leaves_input_and_cost_unknown() {
    let record = codex(
        &[root_rollout(100, 10, 30, 5, 2)],
        "m",
        &loads(TABLE).unwrap(),
    );
    assert_eq!(field(&record, "cache_write"), &Value::int(30));
    assert_eq!(field(&record, "input"), &Value::None);
    assert_eq!(field(&record, "quality.input"), &text(UNKNOWN));
    assert_eq!(field(&record, "cost"), &Value::None);
    assert_eq!(field(&record, "cost_source"), &text(UNKNOWN));
}

#[test]
fn test_a_cached_figure_above_input_leaves_input_unknown() {
    let record = codex(
        &[root_rollout(10, 20, 0, 5, 0)],
        "m",
        &loads(TABLE).unwrap(),
    );
    assert_eq!(field(&record, "input"), &Value::None);
    assert_eq!(field(&record, "cache_read"), &Value::int(20));
    assert_eq!(field(&record, "cost"), &Value::None);
}

#[test]
fn test_a_model_outside_the_table_has_no_cost() {
    let record = codex(&[excerpt()], "other", &loads(TABLE).unwrap());
    assert_eq!(field(&record, "cost"), &Value::None);
    assert_eq!(field(&record, "cost_source"), &text(UNKNOWN));
    assert_eq!(field(&record, "quality.input"), &text(DERIVED));
}

#[test]
fn test_the_table_version_and_currency_are_kept_in_the_record() {
    let record = claude(&[], &loads(TABLE).unwrap());
    assert_eq!(
        fields(&record, ["price_table_version", "currency"]),
        [&Value::int(7), &text("USD")]
    );
}

#[test]
fn test_a_changed_table_does_not_alter_a_built_record() {
    let rollouts = [root_rollout(100, 0, 0, 5, 0)];
    let record =
        ur::from_codex_rollouts(&rollouts, &text("m"), &Value::None, &loads(TABLE).unwrap())
            .unwrap();
    let before = record.to_dict();
    let changed = loads(
        &TABLE
            .replace(r#""version": 7"#, r#""version": 8"#)
            .replace(r#""input": 1.0"#, r#""input": 99.0"#),
    )
    .unwrap();
    assert_eq!(record.to_dict(), before);
    assert_ne!(codex(&rollouts, "m", &changed), before);
}

#[test]
fn test_the_shipped_table_is_versioned() {
    let table = ur::prices().unwrap();
    assert_eq!(
        fields(table, ["version", "currency"]),
        [&Value::int(2), &text("USD")]
    );
    assert!(matches!(field(table, "models"), Value::Dict(_)));
}

#[test]
fn test_every_default_model_has_a_complete_price() {
    // The review and probe defaults come from Python until their modules are ported.
    let mut defaults = BTreeSet::from([
        DEFAULT_MODEL,
        "gpt-6.1-sol",
        "claude-opus-5-5",
        "claude-sonnet-5-5",
    ]);
    defaults.extend(ROLE_ROUTES.iter().filter_map(|(_, route)| route.model));
    let models = field(ur::prices().unwrap(), "models");
    for model in defaults {
        let prices = models
            .get(model)
            .unwrap_or_else(|| panic!("missing price for {model}"));
        for group in ["input", "cache_read", "cache_write", "output"] {
            let price = field(prices, group);
            assert!(
                matches!(price, Value::Int(_) | Value::Float(_)),
                "{model}.{group}"
            );
            assert!(number(price) >= 0.0, "{model}.{group}");
        }
    }
}

#[test]
fn test_a_codex_cost_from_the_shipped_table_prices_every_group() {
    let table = ur::prices().unwrap();
    let record = codex(&[root_rollout(1000, 200, 0, 50, 0)], "gpt-6.1-sol", table);
    let prices = field(table, "models").get("gpt-6.1-sol").unwrap();
    assert_eq!(field(prices, "cache_write"), &Value::Float(0.0000025));
    let expected = ["input", "cache_read", "output"]
        .into_iter()
        .map(|group| number(field(&record, group)) * number(field(prices, group)))
        .sum();
    let cost = field(&record, "cost");
    assert_almost_equal(cost, expected, 12);
    assert_eq!(field(&record, "cost_source"), &text(DERIVED));
    assert!(number(cost) > 0.0);
}

#[test]
fn test_a_cache_write_is_priced_at_the_entered_write_rate() {
    let figures =
        loads(r#"{"input": 0, "cache_read": 0, "cache_write": 1000, "output": 0}"#).unwrap();
    let cost = ur::cost_of(&figures, &text("gpt-6.1-sol"), ur::prices().unwrap()).unwrap();
    assert_almost_equal(&cost, 1000.0 * 0.0000025, 12);
}

#[test]
fn test_an_alias_has_no_price() {
    let models = field(ur::prices().unwrap(), "models");
    for alias in ["opus", "sonnet", "haiku"] {
        assert!(models.get(alias).is_none(), "{alias}");
    }
}

#[test]
fn test_the_table_loads_from_a_copied_package_layout() {
    let request = br#"{"op":"usage_record.load","args":[]}"#;
    let dir = SystemTempRoot.make_dir("usage-record-").unwrap();
    let executable = dir.join("workflow-controller-parity-shim");
    // Another process writes it, else a child of another test could still have it open.
    let copied = Command::new("cp")
        .arg(env!("CARGO_BIN_EXE_workflow-controller-parity-shim"))
        .arg(&executable)
        .status();
    assert!(copied.unwrap().success());
    let mut child = Command::new(&executable)
        .current_dir(&dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(request).unwrap();
    let done = child.wait_with_output().unwrap();
    fs::remove_dir_all(dir).unwrap();

    assert!(done.status.success(), "{done:?}");
    assert!(done.stdout.starts_with(b"#json\n"), "{done:?}");
    assert_eq!(done.stdout, respond(request).unwrap());
}

#[test]
fn test_the_table_is_package_data() {
    let bundled = loads(include_str!("../src/prices.json")).unwrap();
    assert_eq!(ur::prices().unwrap(), &bundled);
}
