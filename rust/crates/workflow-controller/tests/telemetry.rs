use std::collections::{BTreeMap, BTreeSet};

use workflow_controller::telemetry::{self, RowFilters};
use workflow_controller::value::{dict_from_pairs, loads, Value};
use workflow_controller::worker_stream::session_telemetry;
use workflow_core::errors::WorkflowError;

const TARGET: &str = "/repo";
const CREATED: &str = "2026-01-01T00:00:00Z";
const PLAN_PHASE: &str = "AWAITING_LOCAL_PLAN_REVIEW";
const IMPLEMENTATION_PHASE: &str = "AWAITING_LOCAL_IMPLEMENTATION_REVIEW";

fn s(value: &str) -> Value {
    Value::Str(value.into())
}

fn json(value: &str) -> Value {
    loads(value).unwrap()
}

#[track_caller]
fn field<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(value, |value, key| {
        value.get(key).unwrap_or_else(|| panic!("missing {path}"))
    })
}

#[track_caller]
fn as_str(value: &Value) -> &str {
    let Value::Str(value) = value else {
        panic!("expected a string, got {value:?}");
    };
    value
}

fn fields<'a, const N: usize>(value: &'a Value, names: [&str; N]) -> [&'a Value; N] {
    names.map(|name| field(value, name))
}

fn object<'a>(fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    Value::Dict(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    )
}

fn update<'a>(base: Value, fields: impl IntoIterator<Item = (&'a str, Value)>) -> Value {
    let Value::Dict(mut pairs) = base else {
        panic!("expected an object, got {base:?}");
    };
    pairs.extend(fields.into_iter().map(|(key, value)| (key.into(), value)));
    dict_from_pairs(pairs)
}

fn result(turns: i64, cost: f64, api: i64) -> Value {
    let output = 2 * turns;
    let duration = 1000 * turns;
    json(&format!(
        r#"{{
            "type": "result", "subtype": "success", "is_error": false,
            "session_id": "fake-session-id", "terminal_reason": null, "stop_reason": null,
            "result": "ok", "num_turns": {turns}, "permission_denials": [],
            "total_cost_usd": {cost:?}, "duration_ms": {duration}, "duration_api_ms": {api},
            "usage": {{"input_tokens": {turns}, "output_tokens": {output},
                       "cache_creation_input_tokens": 3, "cache_read_input_tokens": 4}},
            "modelUsage": {{"claude-test": {{"inputTokens": {turns}, "outputTokens": {output},
                "cacheCreationInputTokens": 3, "cacheReadInputTokens": 4, "costUSD": {cost:?}}}}}
        }}"#
    ))
}

/// Builds a recorded session with wall times and route dimensions.
fn block<'a>(
    turns: i64,
    cost: f64,
    api: i64,
    overrides: impl IntoIterator<Item = (&'a str, Value)>,
) -> Value {
    let session = session_telemetry(&[result(turns, cost, api)]).unwrap();
    let dimensions = [
        ("job_seconds", Value::int(60)),
        ("worker_seconds", Value::int(50)),
        ("role", s("review-plan")),
        ("model", s("opus")),
        ("effort", s("high")),
        ("harness", s("claude-code")),
        ("workflow_version", s("2.6.0")),
        ("controller_version", s("1.5.0")),
    ];
    update(session, dimensions.into_iter().chain(overrides))
}

fn default_block() -> Value {
    block(2, 1.0, 1000, [])
}

fn failed() -> Value {
    telemetry::failed_block(&WorkflowError::builtin("RuntimeError", "injected"))
}

fn route(harness: Option<&str>) -> Value {
    let base = json(r#"{"role":"review-plan","model":"opus","effort":"high"}"#);
    update(base, harness.map(|name| ("harness", s(name))))
}

fn job<'a>(
    id: &str,
    created: &str,
    overrides: impl IntoIterator<Item = (&'a str, Value)>,
) -> Value {
    let base = object([
        ("job_id", s(id)),
        ("target_repo", s(TARGET)),
        ("status", s("FINISHED")),
        ("created_at", s(created)),
        ("work_item_id", s("wi-1")),
        ("run_id", s("r-1")),
        ("target_workflow_version", s("2.6.0")),
        ("controller_runtime", json(r#"{"version":"1.4.2"}"#)),
        ("worker_route", route(None)),
    ]);
    update(base, overrides)
}

fn courier<'a>(
    id: &str,
    created: &str,
    review: Value,
    overrides: impl IntoIterator<Item = (&'a str, Value)>,
) -> Value {
    let fields = [("kind", s("review")), ("review", review)];
    job(id, created, fields.into_iter().chain(overrides))
}

fn selected(records: &[Value]) -> Vec<Value> {
    telemetry::rows(records, RowFilters::default()).unwrap()
}

fn by_id(rows: &[Value]) -> BTreeMap<&str, &Value> {
    rows.iter()
        .map(|row| (as_str(field(row, "job_id")), row))
        .collect()
}

fn groups(rows: &[Value], by: &str) -> Vec<Value> {
    telemetry::groups(rows, &s(by)).unwrap()
}

fn grouping_records() -> [Value; 4] {
    [
        job("j-1", CREATED, [("telemetry", default_block())]),
        job(
            "j-2",
            "2026-01-02T00:00:00Z",
            [
                ("telemetry", block(4, 3.0, 1000, [("model", s("sonnet"))])),
                ("run_id", s("r-2")),
            ],
        ),
        job(
            "j-3",
            "2026-01-03T00:00:00Z",
            [("telemetry", failed()), ("work_item_id", s("wi-2"))],
        ),
        job(
            "j-4",
            "2026-01-04T00:00:00Z",
            [(
                "telemetry",
                block(6, 5.0, 1000, [("role", s("review-implementation"))]),
            )],
        ),
    ]
}

mod derivation_test {
    use super::*;
    use std::{
        fs,
        path::{Path, PathBuf},
    };
    use workflow_controller::value::{dumps, dumps_with, DumpOptions};
    use workflow_core::temp::{SystemTempRoot, TempRoot};

    struct Runtime(PathBuf);

    impl Runtime {
        fn new() -> Self {
            Self(SystemTempRoot.make_dir("telemetry-").unwrap())
        }

        fn job_path(&self, id: &str) -> PathBuf {
            self.0
                .join("runtime")
                .join("jobs")
                .join(format!("{id}.json"))
        }

        fn write_job<'a>(
            &self,
            id: &str,
            overrides: impl IntoIterator<Item = (&'a str, Value)>,
        ) -> Value {
            let record = job(
                id,
                CREATED,
                std::iter::once(("target_repo", path_value(&self.0.join("repo")))).chain(overrides),
            );
            let path = self.job_path(id);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            let serialized = dumps_with(&record, &DumpOptions::INDENT2_SORTED).unwrap();
            fs::write(path, serialized + "\n").unwrap();
            record
        }

        /// Writes a record with its stream and events in the runtime directory.
        fn legacy_job(&self, id: &str, results: &[Value], events: &[(&str, &str)]) -> Value {
            let directory = self.job_path(id).with_extension("");
            fs::create_dir_all(&directory).unwrap();
            let stdout = directory.join("worker.stdout");
            let event_log = directory.join("events.jsonl");
            write_lines(&stdout, results.iter().map(|event| dumps(event).unwrap()));
            if !events.is_empty() {
                write_lines(
                    &event_log,
                    events.iter().enumerate().map(|(index, (name, at))| {
                        let event = object([
                            ("v", Value::int(1)),
                            ("seq", Value::Int((index + 1).to_string())),
                            ("at", s(at)),
                            ("job_id", s(id)),
                            ("event", s(name)),
                        ]);
                        dumps_with(&event, &DumpOptions::SORTED).unwrap()
                    }),
                );
            }
            self.write_job(
                id,
                [
                    ("worker", json(r#"{"num_turns":1}"#)),
                    (
                        "worker_streams",
                        object([
                            ("stdout_path", path_value(&stdout)),
                            ("stderr_path", path_value(&directory.join("worker.stderr"))),
                            ("events_path", path_value(&event_log)),
                        ]),
                    ),
                ],
            )
        }
    }

    impl Drop for Runtime {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn path_value(path: &Path) -> Value {
        s(path.to_str().unwrap())
    }

    fn write_lines(path: &Path, lines: impl Iterator<Item = String>) {
        let contents: String = lines.map(|line| line + "\n").collect();
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn test_a_record_without_telemetry_is_derived_from_its_stream() {
        let runtime = Runtime::new();
        let record = runtime.legacy_job(
            "j-old",
            &[result(5, 1.0, 100), result(3, 2.5, 300)],
            &[
                ("planned", CREATED),
                ("worker_spawned", "2026-01-01T00:00:05Z"),
                ("completed", "2026-01-01T00:02:00Z"),
            ],
        );
        let path = runtime.job_path("j-old");
        let before = fs::read(&path).unwrap();
        let block = telemetry::record_block(&record).unwrap();
        assert_eq!(field(&block, "derived"), &Value::Bool(true));
        assert_eq!(
            fields(&block, ["results", "turns", "cost_usd", "duration_api_ms"]),
            [
                &Value::int(2),
                &Value::int(8),
                &Value::Float(2.5),
                &Value::int(300)
            ]
        );
        assert_eq!(
            fields(&block, ["job_seconds", "worker_seconds"]),
            [&Value::int(120), &Value::int(115)]
        );
        assert_eq!(
            fields(&block, ["role", "controller_version"]),
            [&s("review-plan"), &s("1.4.2")]
        );
        assert_eq!(fs::read(path).unwrap(), before);
    }

    #[test]
    fn test_a_drained_worker_ends_at_worker_exited() {
        let runtime = Runtime::new();
        let record = runtime.legacy_job(
            "j-drain",
            &[result(1, 1.0, 10)],
            &[
                ("worker_spawned", CREATED),
                ("worker_exited", "2026-01-01T00:00:40Z"),
                ("completed", "2026-01-01T00:01:00Z"),
            ],
        );
        let block = telemetry::record_block(&record).unwrap();
        assert_eq!(field(&block, "worker_seconds"), &Value::int(40));
    }

    #[test]
    fn test_a_job_with_no_stream_contributes_null_figures() {
        let runtime = Runtime::new();
        let missing = path_value(&runtime.0.join("missing"));
        let record = runtime.write_job(
            "j-gone",
            [("worker_streams", object([("stdout_path", missing.clone())]))],
        );
        let block = telemetry::record_block(&record).unwrap();
        assert_eq!(field(&block, "derived"), &Value::Bool(true));
        assert_eq!(
            fields(&block, ["results", "turns", "cost_usd"]),
            [&Value::int(0), &Value::None, &Value::None]
        );
        assert_eq!(
            field(&block, "problems"),
            &Value::List(vec![object([("kind", s("no_stream")), ("path", missing)])])
        );
        assert!(telemetry::unavailable(&block));
    }

    #[test]
    fn test_a_recorded_block_is_read_as_is_and_no_worker_means_no_block() {
        let recorded = job("j-new", CREATED, [("telemetry", default_block())]);
        assert_eq!(telemetry::record_block(&recorded).unwrap(), default_block());
        let blocked = job("j-gate", CREATED, [("status", s("GATE_BLOCKED"))]);
        assert_eq!(telemetry::record_block(&blocked).unwrap(), Value::None);
    }

    #[test]
    fn a_line_outside_the_json_domain_leaves_the_list_whole() {
        let runtime = Runtime::new();
        let events = [
            ("worker_spawned", "2026-01-01T00:00:10Z"),
            ("completed", "2026-01-01T00:01:00Z"),
        ];
        let whole = runtime.legacy_job("j-a", &[result(1, 1.0, 10)], &events);
        let odd = runtime.legacy_job("j-b", &[result(1, 1.0, 10)], &events);
        let deep = "[".repeat(1001) + &"]".repeat(1001);
        let log = runtime
            .job_path("j-b")
            .with_extension("")
            .join("events.jsonl");
        let kept = fs::read_to_string(&log).unwrap();
        let lines = format!(
            "{{\"event\":\"note\",\"at\":\"\\ud800\"}}\n{{\"event\":\"note\",\"x\":{deep}}}\n"
        );
        fs::write(&log, lines + &kept).unwrap();
        assert_eq!(
            telemetry::record_block(&odd).unwrap(),
            telemetry::record_block(&whole).unwrap()
        );
        let rows = telemetry::rows(&[whole, odd], RowFilters::default()).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(field(&rows[1], "telemetry.job_seconds"), &Value::int(60));
    }

    #[test]
    fn test_a_derivation_failure_is_a_failed_block() {
        let runtime = Runtime::new();
        // A turn count beyond the float range makes session telemetry raise.
        let event = update(
            result(1, 1.0, 10),
            [("num_turns", Value::Int(format!("1{}", "0".repeat(309))))],
        );
        let record = runtime.legacy_job("j-x", &[event], &[]);
        let block = telemetry::record_block(&record).unwrap();
        assert_eq!(
            fields(&block, ["failed", "derived"]),
            [&Value::Bool(true), &Value::Bool(true)]
        );
    }
}

mod grouping_test {
    use super::*;

    #[test]
    fn test_filters() {
        let records = grouping_records();
        let work_item = s("wi-2");
        let run = s("r-2");
        let elsewhere = s("/elsewhere");
        let ids = |filters| {
            telemetry::rows(&records, filters)
                .unwrap()
                .iter()
                .map(|row| field(row, "job_id").clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids(RowFilters::default()),
            ["j-1", "j-2", "j-3", "j-4"].map(s)
        );
        assert_eq!(
            ids(RowFilters {
                work_item: Some(&work_item),
                ..RowFilters::default()
            }),
            [s("j-3")]
        );
        assert_eq!(
            ids(RowFilters {
                run: Some(&run),
                ..RowFilters::default()
            }),
            [s("j-2")]
        );
        assert_eq!(
            ids(RowFilters {
                since: Some(telemetry::parse_since(&s("2026-01-03")).unwrap()),
                ..RowFilters::default()
            }),
            ["j-3", "j-4"].map(s)
        );
        assert!(ids(RowFilters {
            target_repo: Some(&elsewhere),
            ..RowFilters::default()
        })
        .is_empty());
    }

    #[test]
    fn test_groups_total_and_mean_and_count_the_unavailable() {
        let rows = selected(&grouping_records());
        let [everything] = telemetry::groups(&rows, &Value::None)
            .unwrap()
            .try_into()
            .unwrap();
        assert_eq!(
            fields(&everything, ["jobs", "telemetry_unavailable"]),
            [&Value::int(4), &Value::int(1)]
        );
        assert_eq!(
            field(&everything, "cost_usd"),
            &json(r#"{"total":9.0,"mean":3.0,"jobs":3}"#)
        );
        assert_eq!(
            field(&everything, "turns"),
            &json(r#"{"total":12,"mean":4.0,"jobs":3}"#)
        );
        let grouped = groups(&rows, "model");
        let by_model: BTreeMap<_, _> = grouped
            .iter()
            .map(|group| (as_str(field(group, "key.model")), group))
            .collect();
        assert_eq!(
            by_model.keys().copied().collect::<Vec<_>>(),
            ["opus", "sonnet"]
        );
        assert_eq!(
            field(by_model["opus"], "cost_usd.total"),
            &Value::Float(6.0)
        );
        assert_eq!(
            field(by_model["opus"], "telemetry_unavailable"),
            &Value::int(1)
        );
        let grouped = groups(&rows, "role,model");
        assert_eq!(
            grouped
                .iter()
                .map(|group| field(group, "key"))
                .collect::<Vec<_>>(),
            [
                json(r#"{"role":"review-implementation","model":"opus"}"#),
                json(r#"{"role":"review-plan","model":"opus"}"#),
                json(r#"{"role":"review-plan","model":"sonnet"}"#),
            ]
            .each_ref()
        );
    }
}

mod rounds_test {
    use super::*;
    use std::{hint::black_box, time::Instant};
    use workflow_controller::review_rounds::{
        self, RoundCounter, STAGE_IMPLEMENTATION, STAGE_PLAN,
    };

    const EXISTING_GROUPING_TEXT: [(Option<&str>, &str); 4] = [
        (
            None,
            r#"jobs: 4
all jobs: 4 job(s), telemetry unavailable 1
  turns 12 (mean 4)
  tokens 57 (mean 19)
  cost $9.00 (mean $3.00)
  API time 3 s (mean 1 s)
  job wall time 180 s (mean 60 s)
  worker wall time 150 s (mean 50 s)
"#,
        ),
        (
            Some("model"),
            r#"jobs: 4, grouped by model
model=opus: 3 job(s), telemetry unavailable 1
  turns 8 (mean 4)
  tokens 38 (mean 19)
  cost $6.00 (mean $3.00)
  API time 2 s (mean 1 s)
  job wall time 120 s (mean 60 s)
  worker wall time 100 s (mean 50 s)
model=sonnet: 1 job(s), telemetry unavailable 0
  turns 4 (mean 4)
  tokens 19 (mean 19)
  cost $3.00 (mean $3.00)
  API time 1 s (mean 1 s)
  job wall time 60 s (mean 60 s)
  worker wall time 50 s (mean 50 s)
"#,
        ),
        (
            Some("role"),
            r#"jobs: 4, grouped by role
role=review-implementation: 1 job(s), telemetry unavailable 0
  turns 6 (mean 6)
  tokens 25 (mean 25)
  cost $5.00 (mean $5.00)
  API time 1 s (mean 1 s)
  job wall time 60 s (mean 60 s)
  worker wall time 50 s (mean 50 s)
role=review-plan: 3 job(s), telemetry unavailable 1
  turns 6 (mean 3)
  tokens 32 (mean 16)
  cost $4.00 (mean $2.00)
  API time 2 s (mean 1 s)
  job wall time 120 s (mean 60 s)
  worker wall time 100 s (mean 50 s)
"#,
        ),
        (
            Some("role,model"),
            r#"jobs: 4, grouped by role,model
role=review-implementation, model=opus: 1 job(s), telemetry unavailable 0
  turns 6 (mean 6)
  tokens 25 (mean 25)
  cost $5.00 (mean $5.00)
  API time 1 s (mean 1 s)
  job wall time 60 s (mean 60 s)
  worker wall time 50 s (mean 50 s)
role=review-plan, model=opus: 2 job(s), telemetry unavailable 1
  turns 2 (mean 2)
  tokens 13 (mean 13)
  cost $1.00 (mean $1.00)
  API time 1 s (mean 1 s)
  job wall time 60 s (mean 60 s)
  worker wall time 50 s (mean 50 s)
role=review-plan, model=sonnet: 1 job(s), telemetry unavailable 0
  turns 4 (mean 4)
  tokens 19 (mean 19)
  cost $3.00 (mean $3.00)
  API time 1 s (mean 1 s)
  job wall time 60 s (mean 60 s)
  worker wall time 50 s (mean 50 s)
"#,
        ),
    ];

    fn at_minute(minute: usize) -> String {
        format!("2026-01-01T00:{minute:02}:00Z")
    }

    fn pre_state(phase: &str, plan: i64, implementation: i64) -> Value {
        object([
            ("phase", s(phase)),
            ("plan_revision", Value::int(plan)),
            ("implementation_revision", Value::int(implementation)),
        ])
    }

    fn protocol(action: &str, snapshot: Value) -> Value {
        object([
            ("action_id", s(action)),
            ("decision", object([("snapshot", snapshot)])),
        ])
    }

    fn protocol_job(
        id: &str,
        action: &str,
        minute: usize,
        pre: Value,
        stored: Option<Value>,
    ) -> Value {
        let snapshot = update(pre.clone(), stored.map(|round| ("review_round", round)));
        job(
            id,
            &at_minute(minute),
            [
                ("telemetry", block(1, 1.0, 1000, [])),
                ("pre_state", pre),
                ("protocol", protocol(action, snapshot)),
            ],
        )
    }

    #[test]
    fn test_text_and_json_of_the_existing_groupings_are_unchanged() {
        let rows = selected(&grouping_records());
        let job_count = Value::Int(rows.len().to_string());
        for by in [None, Some("role"), Some("model"), Some("role,model")] {
            let (_, expected) = EXISTING_GROUPING_TEXT
                .iter()
                .find(|(name, _)| *name == by)
                .unwrap();
            let by = by.map_or(Value::None, s);
            let grouped = telemetry::groups(&rows, &by).unwrap();
            let lines = telemetry::render_text(&grouped, &by, &job_count).unwrap();
            assert_eq!(lines.join("\n") + "\n", *expected, "{by:?}");
        }
        let old_keys = BTreeSet::from([
            "job_id",
            "created_at",
            "status",
            "target_repo",
            "work_item_id",
            "run_id",
            "role",
            "model",
            "derived",
            "unavailable",
            "telemetry",
        ]);
        let serialized = workflow_controller::value::dumps(&Value::List(rows)).unwrap();
        let Value::List(decoded_rows) = json(&serialized) else {
            panic!("expected serialized rows");
        };
        for row in &decoded_rows {
            let Value::Dict(pairs) = row else {
                panic!("expected a row");
            };
            let keys: BTreeSet<_> = pairs.iter().map(|(key, _)| key.as_str()).collect();
            assert_eq!(
                keys.difference(&old_keys).copied().collect::<BTreeSet<_>>(),
                BTreeSet::from([
                    "harness",
                    "action",
                    "stage",
                    "round",
                    "round_source",
                    "review_mode",
                    "lowered",
                ])
            );
            assert_eq!(
                fields(row, ["action", "stage", "round", "round_source"]),
                [&Value::None, &s("none"), &Value::None, &Value::None]
            );
        }
    }

    #[test]
    fn test_a_stored_round_is_the_workflow_s_and_a_missing_one_is_counted() {
        let phase = "AWAITING_EXTERNAL_IMPLEMENTATION_REVIEW";
        let rows = selected(&[
            protocol_job(
                "j-a",
                "implementation.apply_review",
                1,
                pre_state(phase, 1, 1),
                None,
            ),
            protocol_job(
                "j-b",
                "implementation.review.external",
                2,
                pre_state(phase, 1, 2),
                None,
            ),
            protocol_job(
                "j-c",
                "implementation.apply_review",
                3,
                pre_state(phase, 1, 2),
                Some(json(r#"{"implementation":7}"#)),
            ),
        ]);
        let rows = by_id(&rows);
        assert_eq!(
            fields(rows["j-a"], ["stage", "round", "round_source"]),
            [&s("implementation"), &Value::int(1), &s("jobs")]
        );
        assert_eq!(
            fields(rows["j-b"], ["action", "round", "round_source"]),
            [
                &s("implementation.review.external"),
                &Value::int(2),
                &s("jobs")
            ]
        );
        assert_eq!(
            fields(rows["j-c"], ["round", "round_source"]),
            [&Value::int(7), &s("workflow")]
        );
    }

    #[test]
    fn test_a_review_job_that_kept_figures_is_counted_and_one_that_did_not_is_unavailable() {
        let phase = "AWAITING_MANUAL_EXTERNAL_PLAN_REVIEW";
        let kept = object([
            (
                "version",
                Value::int(workflow_controller::worker_stream::TELEMETRY_VERSION),
            ),
            ("results", Value::int(2)),
            ("cost_usd", Value::Float(0.5)),
            (
                "tokens",
                json(r#"{"input":10,"output":20,"cache_creation":30,"cache_read":40}"#),
            ),
        ]);
        let review = |mode: &str| {
            object([
                ("stage", s("plan")),
                ("action_id", s("plan.review.external")),
                ("launched", Value::Bool(true)),
                ("outcome", s("ingested")),
                ("mode", s(mode)),
            ])
        };
        let rows = selected(&[
            courier(
                "c-claude",
                &at_minute(1),
                review("single-provider"),
                [
                    ("pre_state", pre_state(phase, 1, 1)),
                    ("telemetry", kept.clone()),
                ],
            ),
            courier(
                "c-codex",
                &at_minute(2),
                review("cross-model"),
                [("pre_state", pre_state(phase, 1, 1))],
            ),
        ]);
        let by_id = by_id(&rows);
        assert_eq!(
            [
                field(by_id["c-claude"], "unavailable"),
                field(by_id["c-codex"], "unavailable"),
            ],
            [&Value::Bool(false), &Value::Bool(true)]
        );
        assert_eq!(field(by_id["c-claude"], "telemetry"), &kept);
        let grouped = groups(&rows, "review_mode");
        let by_mode: BTreeMap<_, _> = grouped
            .iter()
            .map(|group| (as_str(field(group, "key.review_mode")), group))
            .collect();
        assert_eq!(
            fields(
                by_mode["single-provider"],
                ["cost_usd.total", "tokens.total", "telemetry_unavailable"]
            ),
            [&Value::Float(0.5), &Value::int(100), &Value::int(0)]
        );
        assert_eq!(
            fields(
                by_mode["cross-model"],
                ["cost_usd.total", "telemetry_unavailable"]
            ),
            [&Value::None, &Value::int(1)]
        );
        let job_count = Value::Int(rows.len().to_string());
        let text = telemetry::render_text(&grouped, &s("review_mode"), &job_count).unwrap();
        assert!(text.join("\n").contains("cost $0.50"));
    }

    /// Rebuilds the records captured from the Python test's seeded generator.
    fn synthetic_records(count: usize) -> Vec<Value> {
        const PHASES: [&str; 5] = [
            PLAN_PHASE,
            "AWAITING_PLAN_APPROVAL",
            "AWAITING_EXTERNAL_PLAN_REVIEW",
            IMPLEMENTATION_PHASE,
            "IMPLEMENTING",
        ];
        const ACTIONS: [Option<&str>; 6] = [
            Some("plan.review.local"),
            Some("plan.apply_review"),
            Some("implementation.review.local"),
            Some("implementation.apply_review"),
            Some("functional.apply_findings"),
            None,
        ];
        let revision = |value: &str| {
            if value.is_empty() {
                Value::None
            } else {
                Value::Int(value.into())
            }
        };
        let optional_text = |value: &str| {
            if value.is_empty() {
                Value::None
            } else {
                s(value)
            }
        };
        let records: Vec<_> = include_str!("fixtures/telemetry/round_records.tsv")
            .lines()
            .skip(1)
            .take(count)
            .enumerate()
            .map(|(index, line)| {
                let [phase, plan, implementation, version, stored, repo, item, status, action] =
                    line.split('\t').collect::<Vec<_>>().try_into().unwrap();
                let pre = object([
                    ("phase", s(PHASES[phase.parse::<usize>().unwrap()])),
                    ("plan_revision", revision(plan)),
                    ("implementation_revision", revision(implementation)),
                    ("governing_workflow_version", optional_text(version)),
                ]);
                let mut record = object([
                    ("job_id", s(&format!("s-{index:05}"))),
                    (
                        "created_at",
                        s(&format!(
                            "2026-01-01T00:00:{:02}.{:04}Z",
                            index % 60,
                            index / 60
                        )),
                    ),
                    ("target_repo", s(repo)),
                    ("work_item_id", optional_text(item)),
                    ("pre_state", pre.clone()),
                    ("status", s(status)),
                ]);
                if let Some(action) = ACTIONS[action.parse::<usize>().unwrap()] {
                    let mut snapshot = pre;
                    if !stored.is_empty() {
                        snapshot = update(
                            snapshot,
                            [(
                                "review_round",
                                object([
                                    ("plan", revision(stored)),
                                    ("implementation", Value::int(2)),
                                ]),
                            )],
                        );
                    }
                    record = update(record, [("protocol", protocol(action, snapshot))]);
                }
                record
            })
            .collect();
        assert_eq!(records.len(), count);
        records
    }

    #[test]
    fn test_the_one_pass_rounds_equal_the_count_over_each_record_s_own_prefix() {
        let mut records = synthetic_records(400);
        // An empty telemetry block exposes every record through rows.
        let workers = records
            .iter()
            .map(|record| update(record.clone(), [("telemetry", object([]))]))
            .collect::<Vec<_>>();
        let rows = selected(&workers);
        let rows = by_id(&rows);
        records.sort_by(|a, b| {
            let a = review_rounds::record_key(a).unwrap();
            let b = review_rounds::record_key(b).unwrap();
            a.0.cmp(&b.0)
                .then_with(|| a.1.compare(&b.1).unwrap())
                .then_with(|| a.2.cmp(&b.2))
        });
        let mut checked = 0;
        for (index, record) in records.iter().enumerate() {
            let id = as_str(field(record, "job_id"));
            let action = record
                .get("protocol")
                .map(|protocol| as_str(field(protocol, "action_id")));
            let stage = review_rounds::stage_of(action);
            let actual = fields(rows[id], ["round", "round_source"]);
            if !matches!(stage, STAGE_PLAN | STAGE_IMPLEMENTATION) {
                assert_eq!(actual, [&Value::None, &Value::None], "{id}");
                continue;
            }
            let (round, source) = review_rounds::current_round(
                field(record, "protocol.decision.snapshot"),
                stage,
                &records[..=index],
                field(record, "target_repo"),
                field(record, "work_item_id"),
            )
            .unwrap();
            assert_eq!(actual, [&round, &s(source)], "{id}");
            checked += 1;
        }
        assert!(checked > 100, "{checked}");
    }

    #[test]
    fn test_the_rounds_are_computed_in_one_pass_not_one_prefix_per_record() {
        fn best(count: usize) -> f64 {
            let records: Vec<_> = synthetic_records(count)
                .into_iter()
                .map(|record| {
                    update(
                        record,
                        [("target_repo", s("/r/a")), ("work_item_id", s("w1"))],
                    )
                })
                .collect();
            (0..3)
                .map(|_| {
                    let start = Instant::now();
                    // These records all contribute to the round pass without rendering any rows.
                    black_box(telemetry::rows(&records, RowFilters::default()).unwrap());
                    start.elapsed()
                })
                .min()
                .unwrap()
                .as_secs_f64()
        }

        // Four times the records take about four times as long, or sixteen times if each looks at all
        // before it. A busy machine makes some measurements longer, never shorter.
        let (mut small, mut large) = (f64::MAX, f64::MAX);
        for _ in 0..10 {
            small = small.min(best(500));
            large = large.min(best(2000));
        }
        assert!(large / small.max(1e-6) < 10.0, "{small}, {large}");
        let _counter = RoundCounter::new();
    }

    #[test]
    fn test_same_content_applies_do_not_raise_the_derived_round_and_a_filter_does_not_change_it() {
        let phase = IMPLEMENTATION_PHASE;
        let records = [
            protocol_job(
                "j-1",
                "implementation.apply_review",
                1,
                pre_state(phase, 1, 3),
                None,
            ),
            protocol_job(
                "j-2",
                "implementation.apply_review",
                2,
                pre_state(phase, 1, 3),
                None,
            ),
            protocol_job(
                "j-3",
                "functional.apply_findings",
                3,
                pre_state(phase, 1, 3),
                None,
            ),
            protocol_job(
                "j-4",
                "implementation.review.local",
                4,
                pre_state(phase, 1, 4),
                None,
            ),
        ];
        let rows = selected(&records);
        let by_id = super::by_id(&rows);
        assert_eq!(
            ["j-1", "j-2", "j-4"].map(|id| field(by_id[id], "round")),
            [1, 1, 2].map(Value::int).each_ref()
        );
        assert_eq!(
            fields(by_id["j-3"], ["stage", "round"]),
            [&s("functional"), &Value::None]
        );
        let cap_round = review_rounds::current_round(
            &pre_state(phase, 1, 4),
            "implementation",
            &records,
            &s(TARGET),
            &s("wi-1"),
        )
        .unwrap();
        assert_eq!(
            (&cap_round.0, cap_round.1),
            (field(by_id["j-4"], "round"), "jobs")
        );
        let filtered = telemetry::rows(
            &records,
            RowFilters {
                since: Some(telemetry::parse_since(&s("2026-01-01T00:04:00Z")).unwrap()),
                ..RowFilters::default()
            },
        )
        .unwrap();
        assert_eq!(
            field(super::by_id(&filtered)["j-4"], "round"),
            &Value::int(2)
        );
    }

    #[test]
    fn test_a_derived_plan_round_is_a_lower_bound_kept_apart_from_the_workflow_s() {
        let mut records = Vec::new();
        for (index, id) in ["p-1", "p-2", "p-3", "p-4"].into_iter().enumerate() {
            records.push(protocol_job(
                id,
                "plan.review.external",
                index + 1,
                pre_state(PLAN_PHASE, i64::try_from(index + 1).unwrap(), 1),
                None,
            ));
        }
        records.push(protocol_job(
            "p-5",
            "plan.apply_review",
            5,
            pre_state(PLAN_PHASE, 4, 1),
            None,
        ));
        records.push(protocol_job(
            "p-6",
            "plan.review.external",
            6,
            pre_state(PLAN_PHASE, 4, 1),
            Some(json(r#"{"plan":4}"#)),
        ));
        let rows = selected(&records);
        assert_eq!(
            rows.iter()
                .map(|row| fields(row, ["job_id", "round", "round_source"]))
                .collect::<Vec<_>>(),
            [
                ("p-1", 1, "jobs"),
                ("p-2", 2, "jobs"),
                ("p-3", 3, "jobs"),
                ("p-4", 4, "jobs"),
                ("p-5", 4, "jobs"),
                ("p-6", 4, "workflow"),
            ]
            .map(|(id, round, source)| [s(id), Value::int(round), s(source)])
            .each_ref()
            .map(<[_; 3]>::each_ref)
        );
        let groups = groups(&rows, "stage,round");
        assert_eq!(
            groups
                .iter()
                .map(|group| field(group, "key"))
                .collect::<Vec<_>>(),
            ["1~", "2~", "3~", "4", "4~"]
                .map(|round| object([("stage", s("plan")), ("round", s(round))]))
                .each_ref()
        );
        let sizes: BTreeMap<_, _> = groups
            .iter()
            .map(|group| (as_str(field(group, "key.round")), field(group, "jobs")))
            .collect();
        assert_eq!([sizes["4"], sizes["4~"]], [&Value::int(1), &Value::int(2)]);
    }

    #[test]
    fn test_the_groupings_total_a_plan_loop_by_stage_round() {
        let mut minute = 0;
        let mut records = Vec::new();
        for revision in 1..=5 {
            let pre = pre_state(PLAN_PHASE, revision, 1);
            minute += 1;
            records.push(protocol_job(
                &format!("r-{revision}"),
                "plan.review.external",
                minute,
                pre.clone(),
                None,
            ));
            if revision < 5 {
                minute += 1;
                records.push(protocol_job(
                    &format!("a-{revision}"),
                    "plan.apply_review",
                    minute,
                    pre,
                    None,
                ));
            }
        }
        let rows = selected(&records);
        assert_eq!(rows.len(), 9);
        let grouped = groups(&rows, "stage,round");
        let rounds = grouped
            .iter()
            .map(|group| fields(group, ["key.round", "jobs", "cost_usd.total"]))
            .collect::<Vec<_>>();
        let expected = [
            ("1~", 2, 2.0),
            ("2~", 2, 2.0),
            ("3~", 2, 2.0),
            ("4~", 2, 2.0),
            ("5~", 1, 1.0),
        ]
        .map(|(round, jobs, total)| [s(round), Value::int(jobs), Value::Float(total)]);
        assert_eq!(rounds, expected.each_ref().map(<[_; 3]>::each_ref));
        let grouped = groups(&rows, "action");
        let by_action: BTreeMap<_, _> = grouped
            .iter()
            .map(|group| (as_str(field(group, "key.action")), field(group, "jobs")))
            .collect();
        assert_eq!(
            by_action,
            BTreeMap::from([
                ("plan.apply_review", &Value::int(4)),
                ("plan.review.external", &Value::int(5))
            ])
        );
        let [by_stage] = groups(&rows, "stage").try_into().unwrap();
        assert_eq!(
            fields(&by_stage, ["key", "jobs"]),
            [&json(r#"{"stage":"plan"}"#), &Value::int(9)]
        );
        let pairs = groups(&rows, "work_item,action");
        assert_eq!(
            pairs
                .iter()
                .map(|group| field(group, "key"))
                .collect::<Vec<_>>(),
            [
                json(r#"{"work_item_id":"wi-1","action":"plan.apply_review"}"#),
                json(r#"{"work_item_id":"wi-1","action":"plan.review.external"}"#),
            ]
            .each_ref()
        );
    }
}

mod presentation_test {
    use super::*;

    #[test]
    fn test_summary_text() {
        assert_eq!(
            telemetry::summary_text(&block(144, 11.66, 1320000, [])).unwrap(),
            "cost $11.66, 144 turns, 439 tokens, API 1320 s, job 60 s, worker 50 s"
        );
        let summary = telemetry::completed_summary(&default_block()).unwrap();
        assert_eq!(
            telemetry::summary_text(&summary).unwrap(),
            "cost $1.00, 2 turns, 13 tokens, API 1 s, job 60 s, worker 50 s"
        );
        for block in [
            failed(),
            s("failed"),
            Value::None,
            session_telemetry([]).unwrap(),
        ] {
            assert_eq!(
                telemetry::summary_text(&block).unwrap(),
                "telemetry unavailable"
            );
        }
    }

    #[test]
    fn test_last_finished_is_per_target() {
        let records = [
            job("j-1", CREATED, [("telemetry", block(2, 4.0, 1000, []))]),
            job(
                "j-2",
                "2026-01-05T00:00:00Z",
                [("telemetry", failed()), ("status", s("FAILED"))],
            ),
            job(
                "j-other",
                "2026-02-01T00:00:00Z",
                [
                    ("telemetry", block(2, 9.0, 1000, [])),
                    ("target_repo", s("/elsewhere")),
                ],
            ),
        ];
        let last = telemetry::last_finished(&records, &s(TARGET))
            .unwrap()
            .unwrap();
        assert_eq!(
            telemetry::last_job_text(last).unwrap(),
            "last job telemetry: j-2 (FAILED, wi-1): telemetry unavailable"
        );
        let last = telemetry::last_finished(&records, &Value::None)
            .unwrap()
            .unwrap();
        assert_eq!(field(last, "job_id"), &s("j-other"));
    }
}

fn harness_courier(id: &str, harness: Option<&str>, created: &str) -> Value {
    courier(
        id,
        created,
        object([("action_id", s("plan.review.external"))]),
        [("worker_route", route(harness))],
    )
}

mod harness_row_test {
    use super::*;
    use workflow_controller::harness::worker_adapter;

    fn block_without_harness() -> Value {
        let Value::Dict(mut fields) = default_block() else {
            panic!("expected a telemetry block");
        };
        fields.retain(|(key, _)| key != "harness");
        Value::Dict(fields)
    }

    #[test]
    fn test_a_worker_row_reads_its_routes_harness_or_the_worker_adapters() {
        let block = block_without_harness();
        let records = [
            ("j-1", Some("claude-code")),
            ("j-2", Some("gemini")),
            ("j-3", None),
        ]
        .map(|(id, harness)| {
            job(
                id,
                CREATED,
                [
                    ("telemetry", block.clone()),
                    ("worker_route", route(harness)),
                ],
            )
        });
        let rows = selected(&records);
        let rows = by_id(&rows);
        assert_eq!(
            ["j-1", "j-2", "j-3"].map(|id| field(rows[id], "harness")),
            ["claude-code", "gemini", worker_adapter().name]
                .map(s)
                .each_ref()
        );
        assert_eq!(worker_adapter().name, "claude-code");
    }

    #[test]
    fn test_a_functional_review_row_reads_claude_code() {
        let rows = selected(&[job(
            "j-f",
            CREATED,
            [
                ("kind", s("functional")),
                ("telemetry", block_without_harness()),
                ("worker_route", route(Some("claude-code"))),
            ],
        )]);
        assert_eq!(field(by_id(&rows)["j-f"], "harness"), &s("claude-code"));
    }

    #[test]
    fn test_a_functional_row_reads_the_harness_of_either_tester() {
        let codex = block(
            2,
            1.0,
            1000,
            [
                ("results", Value::int(0)),
                ("harness", s("codex")),
                ("problems", json(r#"[{"kind":"no_stream","path":null}]"#)),
            ],
        );
        let rows = selected(&[
            job(
                "j-fc",
                CREATED,
                [
                    ("kind", s("functional")),
                    ("telemetry", codex.clone()),
                    ("worker_route", route(Some("codex"))),
                ],
            ),
            job(
                "j-fl",
                CREATED,
                [
                    ("kind", s("functional")),
                    ("telemetry", default_block()),
                    ("worker_route", route(Some("claude-code"))),
                ],
            ),
        ]);
        let rows = by_id(&rows);
        assert_eq!(
            ["j-fc", "j-fl"].map(|id| field(rows[id], "harness")),
            ["codex", "claude-code"].map(s).each_ref()
        );
        assert!(telemetry::unavailable(&codex));
    }

    #[test]
    fn test_a_courier_row_reads_its_routes_harness() {
        let rows = selected(&[
            harness_courier("j-codex", Some("codex"), CREATED),
            harness_courier("j-claude", Some("claude-code"), CREATED),
            harness_courier("j-old", None, CREATED),
        ]);
        let rows = by_id(&rows);
        assert_eq!(
            ["j-codex", "j-claude", "j-old"].map(|id| field(rows[id], "harness")),
            ["codex", "claude-code", "claude-code"].map(s).each_ref()
        );
    }

    #[test]
    fn test_a_recorded_block_that_names_a_harness_wins() {
        let rows = selected(&[job(
            "j-w",
            CREATED,
            [
                (
                    "telemetry",
                    block(2, 1.0, 1000, [("harness", s("recorded"))]),
                ),
                ("worker_route", route(Some("claude-code"))),
            ],
        )]);
        assert_eq!(field(by_id(&rows)["j-w"], "harness"), &s("recorded"));
    }
}

mod harness_grouping_test {
    use super::*;

    fn harness_groups(by: &str) -> Vec<Value> {
        let records = [
            job("j-1", CREATED, [("telemetry", default_block())]),
            job(
                "j-2",
                "2026-01-02T00:00:00Z",
                [("telemetry", block(4, 3.0, 1000, [("model", s("sonnet"))]))],
            ),
            harness_courier("j-3", Some("codex"), "2026-01-03T00:00:00Z"),
            harness_courier("j-4", Some("codex"), "2026-01-04T00:00:00Z"),
            job("j-5", "2026-01-05T00:00:00Z", [("telemetry", failed())]),
        ];
        groups(&selected(&records), by)
    }

    #[test]
    fn test_by_harness_counts_codex_reviews_as_unavailable() {
        let grouped = harness_groups("harness");
        let harnesses: Vec<_> = grouped
            .iter()
            .map(|group| as_str(field(group, "key.harness")))
            .collect();
        assert_eq!(harnesses, ["claude-code", "codex"]);
        let by_harness: BTreeMap<_, _> = harnesses.into_iter().zip(&grouped).collect();
        assert_eq!(
            fields(by_harness["codex"], ["jobs", "telemetry_unavailable"]),
            [&Value::int(2), &Value::int(2)]
        );
        assert_eq!(field(by_harness["codex"], "cost_usd.total"), &Value::None);
        assert_eq!(
            fields(by_harness["claude-code"], ["jobs", "telemetry_unavailable"]),
            [&Value::int(3), &Value::int(1)]
        );
        assert_eq!(
            field(by_harness["claude-code"], "cost_usd"),
            &json(r#"{"total":4.0,"mean":2.0,"jobs":2}"#)
        );
    }

    #[test]
    fn test_by_role_harness_and_role_harness_model() {
        let by_role_harness = harness_groups("role,harness");
        assert_eq!(
            by_role_harness
                .iter()
                .map(|group| field(group, "key"))
                .collect::<Vec<_>>(),
            [
                json(r#"{"role":"review-plan","harness":"claude-code"}"#),
                json(r#"{"role":"review-plan","harness":"codex"}"#),
            ]
            .each_ref()
        );
        let by_role_harness_model = harness_groups("role,harness,model");
        let expected = [
            (
                json(r#"{"role":"review-plan","harness":"claude-code","model":"opus"}"#),
                2,
            ),
            (
                json(r#"{"role":"review-plan","harness":"claude-code","model":"sonnet"}"#),
                1,
            ),
            (
                json(r#"{"role":"review-plan","harness":"codex","model":"opus"}"#),
                2,
            ),
        ]
        .map(|(key, jobs)| [key, Value::int(jobs)]);
        assert_eq!(
            by_role_harness_model
                .iter()
                .map(|group| fields(group, ["key", "jobs"]))
                .collect::<Vec<_>>(),
            expected.each_ref().map(<[_; 2]>::each_ref)
        );
    }
}
