//! What the parser reads and which settings an option overrides. What it prints is compared with
//! Python's by the parity cases.

use std::fs;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use workflow_core::pyargparse::{ArgValue, FormatEnv, ParseError};
use workflow_platform::process::Interrupts;

use super::follow::show_run;
use super::io::Output;
use super::options::{functional_options, round_caps, routing_options};
use super::parser::build_parser;
use super::settings::{overrides, round_caps_in_force};
use super::usage_text::UsageWaitInterrupted;
use super::{Args, BudgetClock, Failure, Invocation, SystemBudgetClock};
use crate::errors::ErrorKind;
use crate::routing::{
    no_overrides, resolve_route, RoutingOptions, CONFIG_SOURCE_NONE, CONFIG_SOURCE_ROUTING_CONFIG,
    CONFIG_SOURCE_SETTINGS,
};
use crate::settings::{self, EffectiveSettings, SettingsFile, REVIEW_MODES, SOURCE_CLI};
use crate::value::Value;

const COMMANDS: [&str; 14] = [
    "explain",
    "follow",
    "inspect",
    "milestone-binding",
    "notifications",
    "resume",
    "run",
    "settings",
    "status",
    "step",
    "telemetry",
    "usage",
    "verify-claude",
    "verify-codex",
];

fn try_parse(words: &[&str]) -> Result<Args, ParseError> {
    let argv: Vec<_> = words.iter().map(Into::into).collect();
    let parser = build_parser(|| panic!("nobody asked for the version"), false);
    parser.parse_args_os(&argv, &FormatEnv::default()).map(Args)
}

fn parse(words: &[&str]) -> Args {
    try_parse(words).unwrap_or_else(|error| panic!("{words:?}: {error:?}"))
}

/// The usage error of a command line that must be refused.
fn refused(words: &[&str]) -> String {
    match try_parse(words) {
        Err(ParseError::Exit {
            status: 2, stderr, ..
        }) => stderr,
        Err(other) => panic!("{words:?}: {other:?}"),
        Ok(_) => panic!("{words:?} was accepted"),
    }
}

fn missing() -> SettingsFile {
    settings::load("/nonexistent/none.json".as_ref()).unwrap()
}

fn pairs(args: &Args, dest: &str) -> Vec<(String, String)> {
    match args.0.get(dest) {
        Some(ArgValue::Map(pairs)) => pairs.clone(),
        other => panic!("{dest}: {other:?}"),
    }
}

fn pair(role: &str, value: &str) -> (String, String) {
    (role.to_owned(), value.to_owned())
}

#[test]
fn every_command_is_declared() {
    let error = refused(&["no-such-command"]);
    for command in COMMANDS {
        assert!(
            error.contains(&format!("'{command}'")),
            "{command}: {error}"
        );
    }
    assert_eq!(
        error.matches('\'').count(),
        2 * (COMMANDS.len() + 1),
        "{error}"
    );
    refused(&[]);
}

#[test]
fn global_options_stand_before_the_command() {
    let args = parse(&[
        "--runtime-dir",
        "/rt",
        "--work-item",
        "wi-1",
        "--json",
        "--permission-mode",
        "X",
        "step",
        "/t",
    ]);
    assert_eq!(args.command(), "step");
    assert_eq!(args.text("runtime_dir"), Some("/rt"));
    assert_eq!(args.text("work_item"), Some("wi-1"));
    assert_eq!(args.text("permission_mode"), Some("X"));
    assert_eq!(args.text("repo"), Some("/t"));
    assert!(args.flag("json"));
    let error = refused(&["step", "/t", "--permission-mode", "X"]);
    assert!(error.contains("unrecognized arguments"), "{error}");
}

#[test]
fn each_command_has_its_own_options() {
    let args = parse(&["run", "/t"]);
    // Not given, so the settings file decides.
    assert_eq!(args.value("max_steps"), Value::None);
    assert_eq!(args.text("pause_file"), None);
    refused(&["step", "/t", "--max-steps", "5"]);
    assert!(parse(&["status"]).0.get("repo").is_none());

    let args = parse(&["--runtime-dir", "/rt", "--json", "follow"]);
    let texts = ["repo", "job", "run"].map(|dest| args.text(dest));
    assert_eq!(texts, [Some("."), None, None]);
    assert!(args.flag("json") && !args.flag("from_start"));
    let args = parse(&["follow", "--run", "r1", "--from-start", "/t"]);
    assert_eq!(
        (args.text("run"), args.text("repo")),
        (Some("r1"), Some("/t"))
    );
    assert!(args.flag("from_start"));
    refused(&["follow", "--run", "r1", "--job", "j1"]);
    for command in ["step", "run"] {
        assert!(parse(&[command, "/t", "--follow"]).flag("follow"));
        assert!(!parse(&[command, "/t"]).flag("follow"));
    }
    refused(&["resume", "--follow", "/t"]);
    refused(&["--follow", "step", "/t"]);
}

#[test]
fn an_option_of_a_role_is_repeated() {
    let args = parse(&[
        "--model",
        "sonnet",
        "--effort",
        "high",
        "--role-model",
        "review-plan=opus",
        "--role-model",
        "milestone-plan=m",
        "--role-effort",
        "review-implementation=max",
        "--role-harness",
        "review-plan=codex",
        "--role-harness",
        "functional-tester=codex",
        "--routing-config",
        "/cfg.json",
        "run",
        "/t",
    ]);
    assert_eq!(
        (args.text("model"), args.text("effort")),
        (Some("sonnet"), Some("high"))
    );
    let models = [pair("review-plan", "opus"), pair("milestone-plan", "m")];
    assert_eq!(pairs(&args, "role_model"), models);
    let efforts = [pair("review-implementation", "max")];
    assert_eq!(pairs(&args, "role_effort"), efforts);
    let harnesses = [
        pair("review-plan", "codex"),
        pair("functional-tester", "codex"),
    ];
    assert_eq!(pairs(&args, "role_harness"), harnesses);
    assert_eq!(args.text("routing_config"), Some("/cfg.json"));

    let args = parse(&["step", "/t"]);
    for dest in [
        "model",
        "effort",
        "role_model",
        "role_effort",
        "role_harness",
        "routing_config",
    ] {
        assert_eq!(args.0.get(dest), None, "{dest}");
    }
}

#[test]
fn a_malformed_routing_option_is_a_usage_error_that_names_it() {
    let cases: [&[&str]; 13] = [
        &["--role-model", "review-everything=m"],
        &["--role-effort", "nobody=high"],
        &["--role-model", "review-plan"],
        &["--role-effort", "review-plan="],
        &["--role-model", "review-plan=--resume"],
        &[
            "--role-model",
            "review-plan=a",
            "--role-model",
            "review-plan=b",
        ],
        &[
            "--role-harness",
            "review-plan=claude-code",
            "--role-harness",
            "review-plan=claude-code",
        ],
        &["--role-harness", "nobody=claude-code"],
        &["--role-harness", "milestone-plan=codex"],
        &["--role-harness", "review-plan=claude"],
        &["--role-harness", "review-plan"],
        &["--model="],
        &["--effort=-c"],
    ];
    for options in cases {
        for command in ["step", "run"] {
            let error = refused(&[options, &[command, "/t"]].concat());
            let option = options[0].split('=').next().unwrap();
            assert!(error.contains(&format!("argument {option}: ")), "{error}");
        }
    }
}

#[test]
fn numbers_are_bounded() {
    let caps = [
        "--review-round-cap",
        "--review-local-round-cap",
        "--review-external-round-cap",
    ];
    for option in [caps[0], caps[1], caps[2], "--usage-cap"] {
        let dest = option[2..].replace('-', "_");
        for command in ["step", "run"] {
            for bad in ["0", "101", "x", "-1"] {
                refused(&[command, option, bad, "/t"]);
            }
            let args = parse(&[command, option, "100", "/t"]);
            assert_eq!(args.value(&dest), Value::int(100));
            assert_eq!(parse(&[command, "/t"]).value(&dest), Value::None);
        }
    }
    refused(&["--timeout", "0", "step", "/t"]);
    refused(&["--timeout", "-5", "step", "/t"]);
    refused(&["run", "--max-steps", "0", "/t"]);
    refused(&["resume", "--drain-timeout", "0", "/t"]);
    refused(&["resume", "--drain-timeout", "x", "/t"]);
    let args = parse(&["resume", "--drain-timeout", "90", "/t"]);
    assert_eq!(args.value("drain_timeout"), Value::int(90));
}

#[test]
fn the_review_mode_is_an_option_of_three_commands() {
    for command in ["explain", "step", "run"] {
        for &mode in REVIEW_MODES {
            let args = parse(&[command, "--review-mode", mode, "/t"]);
            assert_eq!(args.text("review_mode"), Some(mode));
        }
        assert_eq!(parse(&[command, "/t"]).text("review_mode"), None);
        refused(&[command, "--review-mode", "sometimes", "/t"]);
    }
}

#[test]
fn an_option_wins_over_the_file() {
    let args = parse(&[
        "--timeout",
        "70",
        "run",
        "--usage-cap",
        "55",
        "--review-mode",
        "manual",
        "--max-steps",
        "2",
        "/t",
    ]);
    let (values, routing) = overrides(&args).unwrap();
    assert!(routing.is_none());
    let effective = settings::resolve(&missing(), &values, None);
    for (key, value) in [
        ("worker.timeout_seconds", Value::int(70)),
        ("usage.run_cap_percent", Value::int(55)),
        ("review.mode", Value::Str("manual".into())),
        ("run.max_steps", Value::int(2)),
    ] {
        assert_eq!(effective.get(key), Some(&value), "{key}");
        assert_eq!(effective.source(key), Some(SOURCE_CLI), "{key}");
    }
    // One that was not given leaves the default.
    assert_eq!(
        effective.get("usage.codex_run_cap_percent"),
        Some(&Value::None)
    );
    assert_eq!(
        effective.source("usage.codex_run_cap_percent"),
        Some("default")
    );
}

#[test]
fn a_round_cap_from_an_option_says_where_it_comes_from() {
    let caps = |options: &[&str]| {
        let args = parse(&[&["step"], options, &["/t"]].concat());
        let (values, _) = overrides(&args).unwrap();
        let effective = settings::resolve(&missing(), &values, None);
        round_caps_in_force(&effective).map(|cap| (cap.cap, cap.origin))
    };
    let own = "its own setting or option";
    let old = "deprecated review.round_cap";
    assert_eq!(caps(&[]), [(6, "built-in"), (4, "built-in")]);
    let external = caps(&["--review-external-round-cap", "9"]);
    assert_eq!(external, [(6, "built-in"), (9, own)]);
    // The value of the default counts when it was given.
    assert_eq!(caps(&["--review-round-cap", "4"]), [(4, old), (4, old)]);
}

/// A folder of a test, removed at its end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let name = format!("wc-{name}-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The settings that `file` gives with the options of `args`. An empty `file` is a missing one.
fn effective(file: &Path, args: &Args) -> EffectiveSettings {
    let (values, routing) = overrides(args).unwrap();
    settings::resolve(&settings::load(file).unwrap(), &values, routing.as_ref())
}

/// Runs `act` in an invocation with the settings of `file`.
fn invoked<T>(words: &[&str], file: &Path, act: impl FnOnce(&mut Invocation) -> T) -> T {
    let (args, interrupts) = (parse(words), Interrupts::never());
    let mut invocation = Invocation {
        args: &args,
        argv: &[],
        block: &[],
        interrupts: &interrupts,
        budget: &SystemBudgetClock,
        out: &mut Output::new(&[]),
        settings: Some(effective(file, &args)),
        open_run: None,
        follower: None,
        brief_warned: false,
    };
    act(&mut invocation)
}

/// The routes for a command line. No program is ever run or looked for.
fn routes(words: &[&str], file: &Path, runtime_root: &Path) -> Result<RoutingOptions, Failure> {
    let args = parse(words);
    let settings = effective(file, &args);
    let interrupts = Interrupts::never();
    routing_options(&args, &settings, runtime_root, false, &interrupts)
}

#[test]
fn the_settings_become_the_options_of_the_reviewers_and_the_tester() {
    let folder = Folder::new("cli-options");
    let (file, root) = (folder.path().join("s.json"), folder.path().join("repo"));
    let runtime = folder.path().join("rt");
    fs::write(&file, "{}").unwrap();
    invoked(&["step", "/t"], &file, |invocation| {
        assert!(invocation
            .reviewer_options(&root, &runtime)
            .unwrap()
            .is_none());
        let mode = invocation.review_mode_options(&root, &runtime).unwrap();
        assert_eq!((mode.mode.as_str(), mode.source), ("auto", "default"));
        let own = &mode.same_provider;
        assert_eq!(
            (own.harness.as_str(), own.binary.as_str()),
            ("claude", "claude")
        );
        assert_eq!((own.timeout_seconds, &own.brief), (3600, &None));
        let tester = functional_options(invocation.effective()).unwrap();
        assert!(tester.automated);
        assert_eq!(tester.timeout_seconds, 3600);
        assert_ne!(tester.claude_home, tester.codex_home);
    });
    let body = r#"{"reviewer":{"harness":"codex","binary":"/x/codex","timeout_seconds":70,
        "same_provider_model":"m","same_provider_effort":"low","brief":"Only crashes."},
        "functional":{"automated":false,"timeout_seconds":900,"host_rerun":true},
        "review":{"round_cap":7,"local_round_cap":2}}"#;
    fs::write(&file, body).unwrap();
    invoked(
        &["step", "--review-mode", "manual", "/t"],
        &file,
        |invocation| {
            let codex = invocation
                .reviewer_options(&root, &runtime)
                .unwrap()
                .unwrap();
            assert_eq!(
                [&codex.harness, &codex.model, &codex.effort, &codex.binary],
                ["codex", "gpt-6.1-sol", "high", "/x/codex"]
            );
            assert_eq!(codex.timeout_seconds, 70);
            assert_eq!(codex.brief.as_deref(), Some("Only crashes."));
            let mode = invocation.review_mode_options(&root, &runtime).unwrap();
            assert_eq!((mode.mode.as_str(), mode.source), ("manual", SOURCE_CLI));
            let own = mode.same_provider;
            assert_eq!(
                [&own.model, &own.effort, &own.binary],
                ["m", "low", "claude"]
            );
            assert_eq!((own.timeout_seconds, own.brief), (70, codex.brief));
            assert_ne!(own.operator_home, codex.operator_home);
            let tester = functional_options(invocation.effective()).unwrap();
            assert!(!tester.automated && tester.host_rerun);
            assert_eq!(tester.timeout_seconds, 900);
            let caps = round_caps(invocation.effective());
            assert_eq!((caps.local, caps.external), (2, 7));
            assert!(!invocation.brief_warned);
        },
    );
}

#[test]
fn a_brief_that_the_reviewed_branch_could_have_written_is_not_used() {
    let folder = Folder::new("cli-brief");
    let at = |name: &str| folder.path().join(name);
    let (root, runtime) = (at("repo"), at("rt"));
    for name in ["repo/.ai-review", "rt/reviews/c23b-1", "config"] {
        fs::create_dir_all(at(name)).unwrap();
    }
    symlink(&root, at("link")).unwrap();
    let places = [
        "repo/s.json",
        "repo/.ai-review/s.json",
        "rt/reviews/c23b-1/s.json",
        "link/s.json",
        "config/../repo/d.json",
    ];
    for place in places {
        let body = r#"{"reviewer":{"harness":"codex","brief":"Only crashes."}}"#;
        fs::write(at(place), body).unwrap();
        invoked(&["step", "/t"], &at(place), |invocation| {
            let codex = invocation
                .reviewer_options(&root, &runtime)
                .unwrap()
                .unwrap();
            // The other settings of the file still count.
            assert_eq!(
                (codex.harness.as_str(), codex.brief),
                ("codex", None),
                "{place}"
            );
            assert!(invocation.brief_warned, "{place}");
            let mode = invocation.review_mode_options(&root, &runtime).unwrap();
            assert_eq!(mode.same_provider.brief, None, "{place}");
        });
    }
}

#[test]
fn the_routes_come_from_the_options_the_file_and_the_given_configuration() {
    let folder = Folder::new("cli-routes");
    let at = |name: &str| folder.path().join(name);
    let (file, missing, config) = (at("s.json"), at("none.json"), at("routing.json"));
    let config_text = config.to_str().unwrap();
    let none = routes(&["step", "/t"], &missing, folder.path()).unwrap();
    assert_eq!(none.config_source.as_deref(), Some(CONFIG_SOURCE_NONE));
    assert_eq!(format!("{none:?}"), format!("{:?}", no_overrides()));

    let section = r#"{"routing":{"roles":{"milestone-plan":{"model":"claude-sonnet-5-5"}}}}"#;
    fs::write(&file, section).unwrap();
    let from_file = routes(&["step", "/t"], &file, folder.path()).unwrap();
    assert_eq!(
        from_file.config_source.as_deref(),
        Some(CONFIG_SOURCE_SETTINGS)
    );
    let body = r#"{"schema_version":1,"roles":{"review-plan":{"effort":"max"}}}"#;
    fs::write(&config, body).unwrap();
    // The file replaces the section as a whole.
    let words = ["--routing-config", config_text, "step", "/t"];
    let given = routes(&words, &file, folder.path()).unwrap();
    assert_eq!(
        given.config_source.as_deref(),
        Some(CONFIG_SOURCE_ROUTING_CONFIG)
    );
    let roles = format!("{:?}", given.overrides.config);
    assert!(
        roles.contains("review-plan") && !roles.contains("milestone-plan"),
        "{roles}"
    );

    let words = [
        "--model",
        "sonnet",
        "--role-harness",
        "review-plan=claude-code",
        "--role-model",
        "review-plan=haiku",
        "--role-effort",
        "review-plan=low",
        "step",
        "/t",
    ];
    let options = routes(&words, &missing, folder.path()).unwrap().overrides;
    assert_eq!(options.cli_model.as_deref(), Some("sonnet"));
    assert_eq!(options.cli_role_models, [pair("review-plan", "haiku")]);
    assert_eq!(options.cli_role_efforts, [pair("review-plan", "low")]);
    assert_eq!(
        options.cli_role_harnesses,
        [pair("review-plan", "claude-code")]
    );

    // The tester and the two local reviewers may run on Codex.
    for role in ["functional-tester", "review-plan", "review-implementation"] {
        let options = [
            ("--role-harness", "codex"),
            ("--role-model", "gpt-6.1-sol"),
            ("--role-effort", "high"),
        ];
        let options = options.map(|(option, value)| [option.to_owned(), format!("{role}={value}")]);
        let mut words: Vec<&str> = options.iter().flatten().map(String::as_str).collect();
        words.extend(["step", "/t"]);
        let given = routes(&words, &missing, folder.path()).unwrap();
        let route = resolve_route(role, &given.overrides).unwrap();
        assert_eq!(
            [
                Some(route.harness.as_str()),
                route.model.as_deref(),
                route.effort.as_deref()
            ],
            ["codex", "gpt-6.1-sol", "high"].map(Some),
            "{role}"
        );
    }
}

#[test]
fn a_model_that_nobody_declared_is_refused_and_nothing_is_written() {
    let folder = Folder::new("cli-models");
    let file = folder.path().join("s.json");
    let route = r#""routing":{"roles":{"milestone-plan":{"model":"claude-opus-5-6"}}}"#;
    fs::write(&file, format!("{{{route}}}")).unwrap();
    let words = ["step", "/t"];
    let refusal = |words: &[&str], file: &Path| match routes(words, file, folder.path()) {
        Err(Failure::Refused(error)) => error,
        other => panic!("{other:?}"),
    };
    let error = refusal(&words, &file);
    assert!(
        error.message.contains("harness.models"),
        "{}",
        error.message
    );
    let declared = r#""harness":{"models":{"claude-code":["claude-opus-5-6"]}}"#;
    fs::write(&file, format!("{{{route},{declared}}}")).unwrap();
    let options = routes(&words, &file, folder.path()).unwrap();
    let models = ("claude-code".to_owned(), vec!["claude-opus-5-6".to_owned()]);
    assert_eq!(options.harness_models, [models]);

    let words = [
        "--role-harness",
        "review-plan=codex",
        "--role-model",
        "review-plan=gpt-6.1-terra",
        "--role-effort",
        "review-plan=high",
        "step",
        "/t",
    ];
    let error = refusal(&words, &folder.path().join("none.json"));
    assert_eq!(error.kind, ErrorKind::RoutingConfigError);
    assert!(error.message.contains("not looked up"), "{}", error.message);
    assert!(!folder.path().join("model-catalog").exists());
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A runtime root with one run and `events` events of it.
fn run_with_events(root: &Path, state: &str, events: usize) {
    fs::create_dir_all(root.join("runs/c23b-r")).unwrap();
    let record = format!(r#"{{"run_id":"c23b-r","target_repo":"/t","state":"{state}"}}"#);
    fs::write(root.join("runs/c23b-r.json"), record).unwrap();
    let event = r#"{"at":"2026-01-01T00:00:00Z","event":"c23b_event"}"#.to_owned() + "\n";
    fs::write(root.join("runs/c23b-r/events.jsonl"), event.repeat(events)).unwrap();
}

#[test]
fn the_display_beside_a_command_ends_when_it_is_told_to() {
    let folder = Folder::new("cli-follower");
    run_with_events(folder.path(), "running", 1);
    let (mut reader, writer) = std::io::pipe().unwrap();
    let (thread, stop) = show_run(
        folder.path(),
        "c23b-r",
        OwnedFd::from(writer).into(),
        3600.0,
    )
    .unwrap();
    let mut first = [0; 1];
    reader.read_exact(&mut first).unwrap();
    assert!(!thread.is_finished());
    stop.store(true, Ordering::SeqCst);
    wait_for("the thread ends", || thread.is_finished());
    let mut text = String::new();
    // Its descriptor is closed, so this ends.
    reader.read_to_string(&mut text).unwrap();
    assert!(text.contains("c23b_event"), "{text}");
}

#[test]
fn a_reader_that_never_reads_does_not_keep_the_command() {
    let folder = Folder::new("cli-stuck");
    // More than a pipe holds.
    run_with_events(folder.path(), "running", 5000);
    let (reader, writer) = std::io::pipe().unwrap();
    let follower = show_run(
        folder.path(),
        "c23b-r",
        OwnedFd::from(writer).into(),
        3600.0,
    );
    invoked(
        &["run", "/t"],
        &folder.path().join("none.json"),
        |invocation| {
            invocation.follower = follower;
            let start = Instant::now();
            invocation.finish(Some(0), false);
            assert!(start.elapsed() < Duration::from_secs(10));
            assert!(invocation.follower.is_none());
        },
    );
    drop(reader);
}

#[test]
fn only_the_option_starts_the_display() {
    let folder = Folder::new("cli-follow");
    let missing = folder.path().join("none.json");
    invoked(&["step", "/t"], &missing, |invocation| {
        invocation.start_follower(folder.path(), "c23b-none");
        assert!(invocation.follower.is_none());
    });
    invoked(&["step", "--follow", "/t"], &missing, |invocation| {
        // There is no such run, so it says so at most and ends.
        invocation.start_follower(folder.path(), "c23b-none");
        assert!(invocation.follower.is_some());
        invocation.finish(None, false);
        assert!(invocation.follower.is_none());
    });
}

#[test]
fn a_pause_of_the_usage_budget_lasts_its_time_or_ends_with_a_ctrl_c() {
    let clock = SystemBudgetClock;
    let (began, before) = (Instant::now(), clock.now());
    clock
        .pause(0.05, &Interrupts::never())
        .expect("nobody ends it");
    assert!(began.elapsed() >= Duration::from_millis(50));
    assert!(clock.now() > before);

    clock
        .pause(600.0, &Interrupts::at_checks(&[1]))
        .expect_err("the Ctrl-C ends it");
}

#[test]
fn an_interrupted_pause_says_whether_a_worker_ran() {
    let message = |mid_job| {
        let deadline = "2026-01-02 03:04:05 UTC (epoch 1767323045)".to_owned();
        UsageWaitInterrupted { deadline, mid_job }.message()
    };
    assert_eq!(
        message(false),
        "interrupted while paused for the usage budget (the pause would have ended at 2026-01-02 \
         03:04:05 UTC (epoch 1767323045)); nothing was started"
    );
    assert_eq!(
        message(true),
        "interrupted while paused for the usage limit reached mid-job (the pause would have ended \
         at 2026-01-02 03:04:05 UTC (epoch 1767323045)); the worker ran and changed nothing, so a \
         new `step` or `run` repeats the step"
    );
}

/// The commands in the texts of a source file: from the name of the program to the next backtick or
/// the end of the text, with every placeholder as it stands there.
fn commands_in(source: &str) -> Vec<String> {
    const PROGRAM: &str = "workflow-controller ";
    let lines = source.lines().map(str::trim_start);
    let code: Vec<&str> = lines.filter(|line| !line.starts_with("//")).collect();
    // A backslash joins a text with its next line.
    let code = code.join("\n").replace("\\\n", "");
    let is_command = |rest: &&str| rest.starts_with(|c: char| c.is_ascii_lowercase() || c == '-');
    let rests = code.match_indices(PROGRAM);
    let rests = rests.map(|(at, _)| &code[at + PROGRAM.len()..]);
    rests
        .filter(is_command)
        .map(|rest| {
            let end = rest.find(['`', '"', '\n']).expect("the text ends");
            rest[..end].trim_end_matches([' ', '.', ';']).to_owned()
        })
        // The names of the package and of the program in a sentence.
        .filter(|command| !command.starts_with("package"))
        .collect()
}

/// A command with a value in place of each placeholder, once for each value that changes its form.
fn rendered(command: &str) -> Vec<String> {
    let forms: &[(&str, &[&str])] = &[
        ("{disposition}", &["new-pr", "abandon"]),
        ("{flag}", &["", " --acknowledge-unverifiable-worker"]),
    ];
    let mut found = vec![command.to_owned()];
    for (placeholder, values) in forms {
        found = found
            .iter()
            .flat_map(|command| {
                values
                    .iter()
                    .map(|value| command.replace(placeholder, value))
            })
            .collect();
        found.dedup();
    }
    let fill = |command: String| {
        let mut parts = command.split('{');
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |done, part| {
            let (_, rest) = part.split_once('}').expect("the placeholder ends");
            format!("{done}x{rest}")
        })
    };
    found.into_iter().map(fill).collect()
}

fn sources(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).expect("the sources") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            if !path.ends_with("parity_ops") {
                sources(&path, found);
            }
        } else if path.extension().is_some_and(|end| end == "rs") && !path.ends_with("tests.rs") {
            found.push(path);
        }
    }
}

#[test]
fn every_command_that_a_text_names_is_one_that_the_parser_accepts() {
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    let mut checked = Vec::new();
    for file in files {
        let source = fs::read_to_string(&file).expect("the source");
        for command in commands_in(&source)
            .iter()
            .flat_map(|found| rendered(found))
        {
            let words: Vec<&str> = command.split_whitespace().collect();
            if let Err(error) = try_parse(&words) {
                panic!("{}: `{command}`: {error:?}", file.display());
            }
            // Global options stand before the command.
            assert!(!command.contains("explain --work-item"), "{command}");
            checked.push(command);
        }
    }
    // The search must go on to find the texts that it is for.
    for wanted in [
        "--work-item x explain x",
        "--runtime-dir x resume x",
        "--runtime-dir x follow x",
        "--runtime-dir x run x",
        "resume --abandon x --acknowledge-unverifiable-worker x",
        "--work-item x milestone-binding --new-pr x",
        "--work-item x milestone-binding --abandon x",
        "settings clean",
        "step x",
    ] {
        assert!(
            checked.iter().any(|found| found == wanted),
            "{wanted}: {checked:?}"
        );
    }
}

#[test]
fn the_command_of_a_hint_names_the_target_and_the_runtime_root() {
    let id = Value::Str("wi-1".into());
    let hint = crate::decision::explain_gate_command("/tmp/my repo", &id).expect("a hint");
    assert_eq!(
        hint,
        "workflow-controller --work-item wi-1 explain '/tmp/my repo'"
    );
    let args = parse(&["--work-item", "wi-1", "explain", "/tmp/my repo"]);
    assert_eq!(args.text("work_item"), Some("wi-1"));
    assert_eq!(args.text("repo"), Some("/tmp/my repo"));

    let (runtime, repo) = (Path::new("/tmp/runtime"), Path::new("/tmp/repo"));
    for (hint, command) in [
        (crate::job::resume_command(repo, Some(runtime)), "resume"),
        (crate::job::follow_command(runtime, repo), "follow"),
    ] {
        let words: Vec<&str> = hint.split(' ').skip(1).collect();
        let args = parse(&words);
        assert_eq!(args.text("command"), Some(command));
        assert_eq!(args.text("runtime_dir"), Some("/tmp/runtime"));
        assert_eq!(args.text("repo"), Some("/tmp/repo"));
    }
}
