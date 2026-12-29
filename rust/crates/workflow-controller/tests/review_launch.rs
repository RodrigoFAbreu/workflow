//! The launch of a review and of the functional tester: what stays after a Ctrl-C at any check, a
//! panic, a failing step of the end, and a deadline. The outcomes are in the parity cases.
//!
//! The kill after a run looks through `/proc` for a tag, so each test runs in a PID namespace of
//! its own (`tests/namespace`). No test starts a real reviewer.

#![deny(unsafe_code)]

#[macro_use]
mod namespace;
mod program;

use std::cell::Cell;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use workflow_controller::claude_build as cb;
use workflow_controller::functional_review as fr;
use workflow_controller::review::{
    self, Attempt, AttemptContext, AttemptError, LaunchResult, OnSpawn, PromptFacts, ReviewError,
    ReviewHarness, ReviewPlan, RunResult, StateIdentity, UsageReadingFailed, CLAUDE,
};
use workflow_controller::value::Value;
use workflow_controller::worker::OWNERSHIP_VAR;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_realpath;
use workflow_platform::process::{start_launcher_if_asked, Interrupts};

use namespace::*;
use program::write_program;

const TESTS: &[(&str, fn())] = tests![
    a_ctrl_c_at_any_check_keeps_the_verdict_and_removes_the_credentials,
    a_ctrl_c_in_the_run_is_raised_after_the_end,
    a_panic_is_raised_after_the_end,
    a_failing_step_neither_skips_the_next_nor_replaces_an_error,
    a_reasoning_that_cannot_be_read_leaves_the_review_alone,
    a_deadline_ends_the_descendants,
    a_ctrl_c_at_any_check_leaves_no_sandbox,
    a_panic_leaves_no_sandbox,
    test_the_probe_gets_the_resolved_binary_and_a_symlink_re_pointed_after_it_still_runs_that_file,
    the_commands_of_a_rerun,
    the_launches_of_a_build,
];

const MODEL: &str = "claude-opus-5-5";
const JOB: &str = "job";

fn main() -> ExitCode {
    start_launcher_if_asked();
    namespace::main(TESTS)
}

type Env = std::collections::BTreeMap<OsString, OsString>;

/// A repository with a checklist, the operator's home and a runtime root beside it.
struct Scene {
    dir: Dir,
}

impl Scene {
    fn new() -> Self {
        let dir = Dir::new();
        let script = r##"
            set -e
            export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
            mkdir rt etc bin operator repo
            echo '{"claudeAiOauth": {"accessToken": "t"}}' > operator/.credentials.json
            cd repo; git init -q -b main; mkdir docs
            printf '# M\n\n## Functional review checklist\n\n| # | Do | Expect |\n| --- | --- | --- |\n| A | run | hello |\n' > docs/ACTIVE_MILESTONE.md
            git add -A; git -c user.name=t -c user.email=t@invalid commit -q -m one"##;
        let status = sh(script).current_dir(&dir.0).status().unwrap();
        assert!(status.success());
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.0.join(name)
    }

    /// What is left of the job in `area` that must not be: the copies of the credentials.
    fn assert_no_credentials(&self, area: &str, case: &str) {
        let home = self.path("rt").join(area).join(JOB).join("claude-home");
        assert!(!home.exists(), "{case}: {home:?}");
    }

    fn launch(
        &self,
        harness: &ReviewHarness,
        with: (Option<StateIdentity>, &Interrupts, Duration),
        out: &mut LaunchResult,
    ) -> review::Result<()> {
        let manifest = [
            ("bundle_id", "b"),
            ("base_commit", "c"),
            ("work_item_id", "item"),
            ("review_content_id", "d"),
            ("plan_revision", "1"),
        ];
        let manifest = manifest.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let (state_identity, interrupts, timeout) = with;
        let binary = self.path("bin/claude").display().to_string();
        let plan = ReviewPlan {
            harness,
            binary: &binary,
            model: MODEL,
            effort: "high",
            timeout,
            worktree: &self.path("repo"),
            runtime_root: &self.path("rt"),
            job_id: JOB,
            operator_home: &self.path("operator"),
            stage: review::stage("plan").unwrap(),
            manifest: &manifest,
            prompt: PromptFacts {
                bundle_dir: "/b",
                brief: None,
                changes_path: None,
                round: None,
            },
            feedback_dir: None,
            state_identity,
            compose: None,
            system_dir: Some(&self.path("etc")),
            inherited_env: &Env::new(),
            interrupts,
        };
        review::launch_review(&plan, None, out)
    }
}

const LONG: Duration = Duration::from_secs(20);

fn text(text: &str) -> Value {
    Value::Str(text.to_owned())
}

fn dispositions(out: &LaunchResult) -> Vec<String> {
    let Some(Value::List(verdicts)) = out.get("verdicts") else {
        return Vec::new();
    };
    let ends = verdicts.iter().map(|entry| entry.get("disposition"));
    ends.map(|end| end.unwrap().py_str().unwrap()).collect()
}

/// An attempt without a process: its verdict has the header that the prompt asks for, but the first
/// one of a job lacks a line.
fn attempt(
    ctx: &AttemptContext,
    prompt: &str,
    _: Option<OnSpawn>,
) -> Result<Attempt, AttemptError> {
    ctx.interrupts
        .check()
        .map_err(|_| ReviewError::Interrupted)?;
    let is_first = !prompt.contains("did not equal the required values");
    let header = prompt.lines().filter(|line| {
        let starts = ["Reviewed ", "Work item:", "Plan revision", "Reviewer "];
        starts.iter().any(|start| line.starts_with(start))
            && !(is_first && line.starts_with("Reviewed bundle ID"))
    });
    let header: Vec<&str> = header.collect();
    let count = ctx.layout.runtime_root.join("runs");
    let runs = fs::read_to_string(&count).unwrap_or_default();
    fs::write(count, runs + "x").unwrap();
    Ok(Attempt {
        run: RunResult {
            pid: 1,
            pgid: 1,
            exit_code: Some(0),
            timed_out: false,
            stdout: Vec::new(),
            stderr: Vec::new(),
        },
        verdict: format!("Status: APPROVE\n{}\n", header.join("\n")),
        limit_error: false,
        limit_detail: None,
        subagents: Vec::new(),
        readings: None,
        failure: None,
        first_readings: None,
        figures: None,
        reasoning: Ok(Value::None),
    })
}

const PLAYED: ReviewHarness = ReviewHarness { attempt, ..CLAUDE };

fn a_ctrl_c_at_any_check_keeps_the_verdict_and_removes_the_credentials() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), "#!/bin/sh\n");
    let mut stopped_after = [0; 3];
    for number in 1.. {
        let _ = fs::remove_file(scene.path("rt/runs"));
        let _ = fs::remove_dir_all(scene.path("rt/reviews"));
        let mut out = LaunchResult::default();
        let interrupts = Interrupts::at_checks(&[number]);
        let ended = scene.launch(&PLAYED, (None, &interrupts, LONG), &mut out);
        scene.assert_no_credentials("reviews", &number.to_string());
        // Every run that ended has its verdict in the result and in a file.
        let runs = fs::read_to_string(scene.path("rt/runs")).unwrap_or_default();
        assert_eq!(dispositions(&out).len(), runs.len(), "{number}");
        for run in 1..=runs.len() {
            let file = format!("rt/reviews/{JOB}-verdict-{run}.md");
            assert!(scene.path(&file).exists(), "{number}");
        }
        match ended {
            Err(ReviewError::Interrupted) => stopped_after[runs.len()] += 1,
            Ok(()) => {
                assert_eq!(out.get("outcome"), Some(&text("verdict")));
                break;
            }
            Err(error) => panic!("{number}: {error:?}"),
        }
    }
    // Before the first run, between the two, and after them.
    assert!(
        stopped_after.iter().all(|&count| count > 0),
        "{stopped_after:?}"
    );
}

/// The run has a verdict file, and a Ctrl-C ends it before that is read.
fn a_ctrl_c_in_the_run_is_raised_after_the_end() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), "#!/bin/sh\n");
    let harness = ReviewHarness {
        attempt: |ctx, _, _| {
            fs::write(ctx.layout.verdict(), "Status: REVISE\n").unwrap();
            fs::write(
                ctx.layout.claude_home().join(".credentials.json"),
                "{\"new\": 1}",
            )
            .unwrap();
            Err(ReviewError::Interrupted.into())
        },
        ..CLAUDE
    };
    let mut out = LaunchResult::default();
    let ended = scene.launch(&harness, (None, &Interrupts::never(), LONG), &mut out);
    assert!(matches!(ended, Err(ReviewError::Interrupted)));
    assert_eq!(dispositions(&out), ["not-ingested: interrupted"]);
    assert_eq!(out.get("credentials"), Some(&text("copied")));
    scene.assert_no_credentials("reviews", "stopped");
}

fn a_panic_is_raised_after_the_end() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), "#!/bin/sh\n");
    let reads = Cell::new(0);
    let identity = || {
        reads.set(reads.get() + 1);
        assert!(reads.get() < 2, "on purpose");
        Ok(None)
    };
    let panics = ReviewHarness {
        attempt: |_, _, _| panic!("on purpose"),
        ..CLAUDE
    };
    let cases: [(&ReviewHarness, Option<StateIdentity>, usize); 2] =
        [(&panics, None, 0), (&PLAYED, Some(&identity), 2)];
    for (harness, identity, verdicts) in cases {
        let mut out = LaunchResult::default();
        let ended = catch_unwind(AssertUnwindSafe(|| {
            scene.launch(harness, (identity, &Interrupts::never(), LONG), &mut out)
        }));
        assert!(ended.is_err());
        assert_eq!(dispositions(&out).len(), verdicts);
        assert_eq!(out.get("credentials"), Some(&text("unchanged")));
        scene.assert_no_credentials("reviews", "panic");
    }
}

fn a_failing_step_neither_skips_the_next_nor_replaces_an_error() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), "#!/bin/sh\n");
    let end_readings = |_: &Path| Err(WorkflowError::builtin("ValueError", "no readings"));
    let fails = ReviewHarness {
        end_readings,
        ..PLAYED
    };
    let both = ReviewHarness {
        attempt: |_, _, _| Err(WorkflowError::builtin("ValueError", "in flight").into()),
        ..fails
    };
    for (harness, message) in [(fails, "no readings"), (both, "in flight")] {
        let mut out = LaunchResult::default();
        let ended = scene.launch(&harness, (None, &Interrupts::never(), LONG), &mut out);
        match ended {
            Err(ReviewError::Raised(error)) => assert_eq!(error.to_string(), message),
            other => panic!("{other:?}"),
        }
        assert_eq!(out.get("credentials"), Some(&text("unchanged")));
        let left = fs::read_dir(scene.path("rt/reviews").join(JOB)).unwrap();
        assert_eq!(left.count(), 0);
    }
}

fn a_reasoning_that_cannot_be_read_leaves_the_review_alone() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), "#!/bin/sh\n");
    let fails = ReviewHarness {
        attempt: |ctx, prompt, on_spawn| {
            let mut made = attempt(ctx, prompt, on_spawn)?;
            made.reasoning = Err(UsageReadingFailed {
                text: "RuntimeError: injected".to_owned(),
            });
            Ok(made)
        },
        ..CLAUDE
    };
    let [control, failed] = [PLAYED, fails].map(|harness| {
        let mut out = LaunchResult::default();
        let ended = scene.launch(&harness, (None, &Interrupts::never(), LONG), &mut out);
        ended.unwrap();
        out
    });
    assert_eq!(control.get("outcome"), Some(&text("verdict")));
    for name in ["outcome", "status", "verdict", "telemetry", "credentials"] {
        assert_eq!(failed.get(name), control.get(name), "{name}");
    }
    assert_eq!(control.get("usage_reasoning_failed"), None);
    let problem = failed.get("usage_reasoning_failed");
    assert_eq!(problem, Some(&text("RuntimeError: injected")));
}

fn a_deadline_ends_the_descendants() {
    let scene = Scene::new();
    let (ids, binary) = (scene.path("ids"), scene.path("bin/claude"));
    let script = format!(
        "#!/bin/sh\nsleep 60 & echo $! > {0}\nsetsid sleep 60 & echo $! >> {0}\necho $$ >> {0}\nsleep 60\n",
        ids.display()
    );
    write_program(&binary, &script);
    let mut out = LaunchResult::default();
    let started = Instant::now();
    let limit = Duration::from_secs(1);
    let ended = scene.launch(&CLAUDE, (None, &Interrupts::never(), limit), &mut out);
    ended.unwrap();
    assert!(started.elapsed() < LONG);
    assert_eq!(out.get("outcome"), Some(&text("timeout")));
    let ids = fs::read_to_string(ids).unwrap();
    assert_eq!(ids.lines().count(), 3);
    for id in ids.lines() {
        until(|| !runs(id.parse().unwrap()));
    }
    scene.assert_no_credentials("reviews", "deadline");
}

// ---- the functional tester ----

/// The stream of a tester that ran all flows.
const TESTER: &str = r#"#!/bin/sh
cat > /dev/null
echo '{"type": "system", "subtype": "init", "session_id": "s", "tools": ["Bash"], "mcp_servers": [], "model": "claude-opus-5-5", "permissionMode": "dontAsk", "slash_commands": [], "apiKeySource": "none", "skills": [], "plugins": []}'
echo '{"type": "result", "subtype": "success", "is_error": false, "result": "ok", "total_cost_usd": 0.5, "usage": {"input_tokens": 3, "output_tokens": 4}}'
"#;

fn test_flows(
    scene: &Scene,
    spawned: OnSpawn,
    interrupts: &Interrupts,
) -> (fr::Result<()>, LaunchResult) {
    test_flows_after(scene, &|_| Ok(()), spawned, interrupts)
}

fn test_flows_after(
    scene: &Scene,
    probe: &dyn Fn(&Path) -> fr::Result<()>,
    spawned: OnSpawn,
    interrupts: &Interrupts,
) -> (fr::Result<()>, LaunchResult) {
    let never = Interrupts::never();
    let candidate = fr::capture_candidate(&scene.path("repo"), "HEAD", None, &never).unwrap();
    let flows = fr::candidate_flows(&candidate, &never).unwrap();
    let binary = scene.path("bin/claude").display().to_string();
    let plan = review::FunctionalPlan {
        candidate: &candidate,
        flows: &flows,
        runtime_root: &scene.path("rt"),
        job_id: JOB,
        work_item_id: "item",
        operator_home: &scene.path("operator"),
        binary: &binary,
        model: MODEL,
        effort: Some("medium"),
        timeout: LONG,
        interpreter: fr::Interpreter {
            python: "/usr/bin/python3".as_ref(),
            package_parent: Path::new("/opt/pkg"),
        },
        tmp_roots: &["/var/tmp".into()],
        probe: Some(probe),
        system_dir: Some(&scene.path("etc")),
        inherited_env: &Env::new(),
        interrupts,
    };
    let mut out = LaunchResult::default();
    let ended = review::launch_functional(&plan, Some(spawned), &mut out);
    (ended, out)
}

fn assert_no_sandbox(scene: &Scene, case: &str) {
    let area = scene.path("rt/functional");
    let left = fs::read_dir(area).map_or(0, |entries| entries.count());
    assert_eq!(left, 0, "{case}");
}

fn a_ctrl_c_at_any_check_leaves_no_sandbox() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), TESTER);
    let (mut before, mut after) = (0, 0);
    // Each wait looks more than once, so a step leaves some checks out.
    for number in (1..).step_by(5) {
        let ran = Cell::new(false);
        let mut spawned = |_: i32, _: i32| {
            ran.set(true);
            Ok(())
        };
        let interrupts = Interrupts::at_checks(&[number]);
        let (ended, out) = test_flows(&scene, &mut spawned, &interrupts);
        scene.assert_no_credentials("functional", &number.to_string());
        match ended {
            Err(fr::ReviewError::Interrupted) => {
                assert_no_sandbox(&scene, &number.to_string());
                *(if ran.get() { &mut after } else { &mut before }) += 1;
            }
            Ok(()) => {
                assert_eq!(out.get("outcome"), Some(&text("ran")));
                assert_eq!(out.get("keep"), Some(&Value::Bool(false)));
                assert!(out.sandbox.as_deref().unwrap().is_dir());
                review::settle_functional(&out).unwrap();
                assert_no_sandbox(&scene, "settled");
                break;
            }
            Err(error) => panic!("{number}: {error:?}"),
        }
    }
    assert!(before > 0 && after > 0, "{before}, {after}");
}

fn a_panic_leaves_no_sandbox() {
    let scene = Scene::new();
    write_program(&scene.path("bin/claude"), TESTER);
    let mut spawned = |_: i32, _: i32| panic!("on purpose");
    let ended = catch_unwind(AssertUnwindSafe(|| {
        test_flows(&scene, &mut spawned, &Interrupts::never())
    }));
    assert!(ended.is_err());
    assert_no_sandbox(&scene, "panic");
}

/// `test_claude_build.py::LaunchTests`: an installer may change the link between the check and the start.
fn test_the_probe_gets_the_resolved_binary_and_a_symlink_re_pointed_after_it_still_runs_that_file()
{
    let scene = Scene::new();
    for name in ["a", "b"] {
        let log = scene.path(name).display().to_string();
        let program = TESTER.replacen('\n', &format!("\necho ran > {log}\n"), 1);
        write_program(&scene.path(&format!("bin/claude-{name}")), &program);
    }
    let link = scene.path("bin/claude");
    symlink("claude-a", &link).unwrap();
    let probe = |binary: &Path| {
        assert_eq!(binary, py_realpath(&scene.path("bin/claude-a")).unwrap());
        fs::remove_file(&link).unwrap();
        symlink("claude-b", &link).unwrap();
        Ok(())
    };
    let mut spawned = |_: i32, _: i32| Ok(());
    let (ended, out) = test_flows_after(&scene, &probe, &mut spawned, &Interrupts::never());
    ended.unwrap();
    assert_eq!(out.get("outcome"), Some(&text("ran")));
    review::settle_functional(&out).unwrap();
    assert!(scene.path("a").exists() && !scene.path("b").exists());
}

// ---- for the rerun on the host and the check of a build ----

fn the_commands_of_a_rerun() {
    let scene = Scene::new();
    let never = Interrupts::never();
    let env: Env = [
        ("PATH".into(), "/usr/bin:/bin".into()),
        (OWNERSHIP_VAR.into(), "rerun".into()),
    ]
    .into();
    let run = |script: &str, timeout, interrupts: &Interrupts| {
        let argv = ["sh", "-c", script].map(OsString::from);
        let command = fr::HostCommand {
            argv: &argv,
            cwd: &scene.path("repo"),
            env: &env,
            timeout,
            stdin: Some("given\n"),
        };
        review::run_on_host(&command, interrupts)
    };
    let ran = run("ls; cat; echo no >&2; exit 3", LONG, &never).unwrap();
    assert_eq!((ran.exit_code, ran.timed_out), (Some(3), false));
    assert_eq!(
        (&ran.stdout[..], &ran.stderr[..]),
        (&b"docs\ngiven\n"[..], &b"no\n"[..])
    );
    let late = run("sleep 60", Duration::from_millis(200), &never).unwrap();
    assert!(late.timed_out);
    let stopped = run("sleep 60", LONG, &Interrupts::at_checks(&[2]));
    assert!(matches!(stopped, Err(fr::ReviewError::Interrupted)));

    let snapshot = |exclude: &[PathBuf]| {
        review::snapshot_on_host(&scene.path("repo"), exclude, &never).unwrap()
    };
    let before = snapshot(&[]);
    fs::write(scene.path("repo/new"), "x").unwrap();
    assert_ne!(snapshot(&[]).files, before.files);
    assert_eq!(snapshot(&["new".into()]).files, before.files);
}

fn the_launches_of_a_build() {
    let scene = Scene::new();
    let (binary, never) = (scene.path("bin/claude"), Interrupts::never());
    let script = "#!/bin/sh\n[ \"$1\" = --version ] && { echo 9.9.9; exit; }\ncat; echo \"$TMPDIR $PATH $CLAUDE_CONFIG_DIR $PWD $WORKFLOW_CONTROLLER_OWNERSHIP\"; echo \"$@\" >&2; [ \"$PATH\" != slow ] || exec /bin/sleep 60\n";
    write_program(&binary, script);
    let version = review::claude_version(&binary, &never).unwrap();
    assert_eq!(version.stdout, b"9.9.9\n");
    let missing = review::claude_version(&scene.path("none"), &never);
    match missing {
        Err(fr::ReviewError::Raised(error)) => assert!(error.is_a("OSError")),
        other => panic!("{other:?}"),
    }

    let runtime_root = scene.path("rt");
    let job = cb::Job {
        runtime_root: &runtime_root,
        area: cb::SCRATCH_AREA,
        job_id: JOB,
    };
    fs::create_dir_all(scene.path("rt/verify-claude/job")).unwrap();
    review::make_build_home(&job, &scene.path("operator")).unwrap();
    let home = scene.path("rt/verify-claude/job/claude-home");
    let copied = fs::metadata(home.join(".credentials.json")).unwrap();
    assert_eq!(copied.permissions().mode() & 0o777, 0o600);

    let flags = fr::tester_flags(Path::new("/settings.json"));
    let (tmp, cwd) = (Path::new("/tmp/x"), scene.path("repo"));
    let launch = |search_path: Option<&str>, timeout, interrupts: &Interrupts| {
        let launch = cb::Launch {
            binary: &binary,
            model: MODEL,
            effort: "low",
            flags: &flags,
            job,
            tmp,
            search_path: search_path.map(AsRef::as_ref),
            cwd: &cwd,
            prompt: "the prompt\n",
            timeout,
        };
        review::launch_build(&launch, interrupts)
    };
    let done = launch(None, LONG, &never).unwrap();
    let said = String::from_utf8(done.stdout).unwrap();
    let cwd_text = py_realpath(&cwd).unwrap().display().to_string();
    let own = format!("/tmp/x {}:", scene.path("bin").display());
    assert!(said.starts_with(&format!("the prompt\n{own}")), "{said}");
    let end = format!(" {} {cwd_text} verify-claude\n", home.display());
    assert!(said.ends_with(&end), "{said}");
    let argv = review::functional_argv(&binary, MODEL, "low", &flags).unwrap();
    let argv: Vec<&str> = argv[1..].iter().map(|arg| arg.to_str().unwrap()).collect();
    assert_eq!(
        String::from_utf8(done.stderr).unwrap(),
        argv.join(" ") + "\n"
    );

    // `cat` is not on this path; the shell goes on without it.
    let late = launch(Some("slow"), Duration::from_millis(300), &never);
    match late {
        Err(fr::ReviewError::Raised(error)) => assert!(error.is_a("TimeoutExpired"), "{error:?}"),
        other => panic!("{other:?}"),
    }
    let stopped = launch(Some("slow"), LONG, &Interrupts::at_checks(&[2]));
    assert!(matches!(stopped, Err(fr::ReviewError::Interrupted)));
}
