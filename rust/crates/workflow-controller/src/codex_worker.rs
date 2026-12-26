//! Port of `controller/codex_worker.py`: the run of a Codex worker in its private clone.
//!
//! [`launch_codex_worker`] renders the command, lets only a verified build run, prepares the sandbox of
//! [`crate::codex_worker_sandbox`] and starts `codex exec` in the clone. After the run it checks that
//! nothing but commits changed the `.git` of the clone and that the build is the same. What it shares
//! with the run of the tester is in [`crate::codex_tester`].

use std::path::Path;
use std::time::{Duration, Instant};

use workflow_core::pyfmt::os::{path_text, py_exists, py_join, py_normalize, py_realpath};
use workflow_core::pyfmt::{py_repr_str, py_strip};
use workflow_platform::process::Interrupts;

use crate::codex_sandbox::{BuildPlan, Launch, StandIns};
use crate::codex_tester::{self as shared, admitted_build, build_breach};
use crate::codex_worker_job::{limit_fact, LaunchOptions};
use crate::codex_worker_sandbox::{self as ws, Worker, WorkerLayout};
use crate::command_files::render_command;
use crate::decision::COMMANDS_REL_DIR;
use crate::errors::ErrorKind;
use crate::gitrepo::Environment;
use crate::pynum::format_g;
use crate::review::{
    refuse, resolve_binary, run_bounded, Bounds, LaunchResult, Result, ReviewError, RolloutScan,
    RunResult, Settlement,
};
use crate::runtime::Raised;
use crate::value::Value;
use crate::worker::{WorkerResult, AMBIGUOUS, FAILURE, INTERRUPTED, SUCCESS};

/// The `subtype` of a result: how the run ended.
pub const SUBTYPE_SUCCESS: &str = "success";
pub const SUBTYPE_TIMEOUT: &str = "timeout";
pub const SUBTYPE_SIGNAL: &str = "terminated_by_signal";
pub const SUBTYPE_LIMIT: &str = "usage_limit";
pub const SUBTYPE_EXIT: &str = "non_zero_exit";
pub const SUBTYPE_NO_MESSAGE: &str = "no_final_message";
pub const SUBTYPE_BREACH: &str = "sandbox_breach";

/// What a launch gets besides the [`LaunchOptions`] of its job.
#[derive(Clone, Copy)]
pub struct CodexWorkerPlan<'a> {
    /// `/<name> [arguments]`, a Workflow command.
    pub task: &'a str,
    /// The input of Codex in place of the rendered command. The task must still be one.
    pub prompt: Option<&'a str>,
    /// A path, or a name on `PATH`.
    pub binary: &'a str,
    pub stand_ins: StandIns<'a>,
    /// Our own environment.
    pub inherited_env: &'a Environment,
    /// The operator's home, which no readable folder may hold; without it that of the current user.
    pub real_home: Option<&'a Path>,
    /// [`crate::codex_sandbox::SYSTEM_READ_DIRS`] and [`crate::review::SYSTEM_LAYER_DIR`], but in a test.
    pub system_dirs: &'a [&'a str],
    pub system_dir: &'a Path,
    pub interrupts: &'a Interrupts,
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn refused<T>(message: impl Into<String>, check: &str, entry: impl Into<String>) -> Result<T> {
    let evidence = vec![("check", string(check)), ("entry", string(entry))];
    Err(refuse(message, evidence))
}

/// The outcome of a run, its subtype and its detail: the deadline, then a signal, then a limit that
/// Codex recorded, then the exit code, then a missing message. `timeout` is in seconds.
pub fn classify(
    ran: &RunResult,
    scan: &RolloutScan,
    message: &str,
    timeout: f64,
) -> (&'static str, &'static str, String) {
    if ran.timed_out {
        let seconds = format_g(timeout);
        let detail = format!("the worker did not finish within {seconds} seconds");
        return (INTERRUPTED, SUBTYPE_TIMEOUT, detail);
    }
    if let Some(code) = ran.exit_code.filter(|code| *code < 0) {
        let detail = format!("codex exec was terminated by signal {}", -code);
        return (INTERRUPTED, SUBTYPE_SIGNAL, detail);
    }
    if scan.limit_error {
        return (FAILURE, SUBTYPE_LIMIT, shared::limit_detail(scan));
    }
    if ran.exit_code != Some(0) {
        return (FAILURE, SUBTYPE_EXIT, shared::exit_detail(ran));
    }
    if message.is_empty() {
        let detail = shared::NO_MESSAGE.to_owned();
        return (AMBIGUOUS, SUBTYPE_NO_MESSAGE, detail);
    }
    (SUCCESS, SUBTYPE_SUCCESS, String::new())
}

/// The name and the arguments of a task, which must be a command.
fn parse_task(task: &str) -> Result<(&str, &str)> {
    match py_strip(task).strip_prefix('/') {
        Some(command) if !command.is_empty() => {
            let (name, arguments) = command.split_once(' ').unwrap_or((command, ""));
            Ok((name, py_strip(arguments)))
        }
        _ => {
            let message = "the Codex worker's task must be a slash command (/<name> [arguments])";
            refused(message, "task", task.chars().take(80).collect::<String>())
        }
    }
}

/// Refuses a folder that is not the clean clone of the job, a runtime root that the worker can write,
/// and a job that ran before: its session files and its credentials would count for this run.
fn check_placement(layout: &WorkerLayout, cwd: &Path, runtime_root: &Path) -> Result<()> {
    let (cwd, worktree) = (py_normalize(cwd), layout.worktree());
    if cwd != worktree {
        let (cwd, worktree) = (path_text(&cwd), path_text(&worktree));
        let message = format!("the working directory {cwd} is not the job's worktree {worktree}");
        return refused(message, "cwd", cwd);
    }
    ws::check_worktree(&worktree)?;
    ws::check_nested(&worktree)?;
    let folders = [("tree", worktree), ("scratch", layout.scratch())];
    if let Some((root, message)) = shared::record_in_reach::<Worker>(runtime_root, folders)? {
        return refused(message, "runtime_root", path_text(&root));
    }
    let codex_home = layout.codex_home();
    if py_exists(&codex_home) {
        let message = format!(
            "the job {} already has a Codex home ({}): a launch takes a fresh job id",
            py_repr_str(&layout.job.job_id.to_string_lossy()),
            path_text(&codex_home)
        );
        return refused(message, "job", "codex-home");
    }
    Ok(())
}

/// Adds why a check after the run refused, or could not read something. Another error stays one.
fn note(breach: &mut Vec<String>, name: &str, checked: Result<()>) -> Result<()> {
    match checked {
        Err(ReviewError::Raised(error)) if is_breach(&error) => {
            breach.push(format!("{name}: {error}"));
            Ok(())
        }
        other => other,
    }
}

fn is_breach(error: &Raised) -> bool {
    let refusal = ErrorKind::ReviewLaunchRefusedError;
    matches!(error, Raised::Refusal(error) if error.kind == refusal) || error.is_a("OSError")
}

/// Runs the command of `plan` as a Codex worker in the clone of its job, `options.cwd`.
///
/// Nothing is written or started before the task, the binary, its build and the clone are accepted. An
/// error means that `codex exec` was not started, or that what it left cannot be judged. However the
/// launch ends, refreshed credentials are copied back and their copy is removed; the rest of the job
/// stays for the caller.
///
/// The `stream_diagnosis` has the usage that Codex recorded (`readings`, `subagents`,
/// `usage_rollouts`), what became of the `credentials`, the `breach` (one text for each way in which the
/// clone or the build can no longer be trusted, which makes any outcome a failure), the `detail` and the
/// `subtype`, and the `usage_limit` when that ended the run and is known.
pub fn launch_codex_worker(plan: &CodexWorkerPlan, options: LaunchOptions) -> Result<WorkerResult> {
    let (runtime_root, cwd) = (options.runtime_root, options.cwd);
    let (name, arguments) = parse_task(plan.task)?;
    let prompt = match plan.prompt {
        Some(prompt) => prompt.to_owned(),
        None => {
            let commands_dir = py_join(cwd, Path::new(COMMANDS_REL_DIR));
            render_command(name, arguments, &commands_dir)?.prompt
        }
    };
    // A link is kept: Codex finds its interpreter beside it.
    let binary = resolve_binary(plan.binary)?;
    let admitted = match admitted_build(runtime_root, &binary)? {
        Ok(digest) => digest,
        Err(message) => return refused(message, "build", "verify-codex"),
    };
    let target = py_realpath(&binary)?;
    let layout = WorkerLayout::new(runtime_root, options.job_id);
    check_placement(&layout, cwd, runtime_root)?;
    let guard = || ws::guard_digest(&layout.worktree(), options.workflow_metadata);
    let before = guard()?;

    let mut diagnosis = LaunchResult::default();
    diagnosis.set_all([
        ("harness", string("codex")),
        ("readings", Value::List(Vec::new())),
        ("subagents", Value::List(Vec::new())),
        ("usage_rollouts", Value::List(Vec::new())),
        ("credentials", Value::None),
        ("breach", Value::List(Vec::new())),
        ("detail", string("")),
    ]);
    // A route may leave the model or the effort out, and Python then writes its `None`.
    let launch = Launch {
        model: options.route.model.as_deref().unwrap_or("None"),
        effort: options.route.effort.as_deref().unwrap_or("None"),
    };
    let build = BuildPlan {
        runtime_root,
        job_id: options.job_id.as_ref(),
        operator_home: options.operator_home,
        binary: &binary,
        ownership_tag: options.job_id.as_ref(),
        launch,
        prompt: None,
        stand_ins: plan.stand_ins,
        extra_readable: &[],
        inherited: plan.inherited_env,
        real_home: plan.real_home,
        system_dirs: plan.system_dirs,
        system_dir: plan.system_dir,
    };
    let (mut built, mut ran) = (None, None);
    let mut settlement = Settlement::<ReviewError>::after(|| {
        let built = built.insert(ws::build::<Worker>(&build, plan.interrupts)?);
        shared::check_prepared(built, &binary, plan.system_dir, plan.interrupts)?;
        let limit = options.timeout.map(Duration::try_from_secs_f64);
        let bounds = Bounds {
            cwd: &layout.worktree(),
            env: &built.environment,
            // A limit that is too long for a clock is none.
            timeout: limit.and_then(|limit| limit.ok()).unwrap_or(Duration::MAX),
            stdin_text: Some(&prompt),
        };
        let started = Instant::now();
        let result = run_bounded(
            &built.argv,
            &bounds,
            Some(options.on_spawn),
            plan.interrupts,
        )?;
        ran = Some((result, started.elapsed()));
        Ok(())
    });
    let scan = match &built {
        Some(built) => {
            let home = options.operator_home;
            shared::settle(&mut settlement, built, home, &mut diagnosis)
        }
        None => {
            settlement.step(|| shared::remove_credentials(&layout));
            RolloutScan::default()
        }
    };
    settlement.finish()?;
    let Some((ran, duration)) = ran else {
        unreachable!("a launch without a run ended with an error");
    };

    let message = shared::final_message(&layout);
    let timeout = options.timeout.unwrap_or(f64::INFINITY);
    let (mut outcome, mut subtype, detail) = classify(&ran, &scan, &message, timeout);
    let mut breach = Vec::new();
    let guarded = guard().and_then(|after| ws::check_guard(&before, &after));
    note(&mut breach, "guard", guarded)?;
    note(&mut breach, "nested", ws::check_nested(&layout.worktree()))?;
    breach.extend(build_breach(
        runtime_root,
        &binary,
        admitted.as_deref(),
        &target,
    )?);
    if !breach.is_empty() {
        (outcome, subtype) = (FAILURE, SUBTYPE_BREACH);
    }
    diagnosis.set_all([
        ("subtype", string(subtype)),
        ("detail", string(detail)),
        (
            "breach",
            Value::List(breach.into_iter().map(string).collect()),
        ),
    ]);
    if subtype == SUBTYPE_LIMIT {
        let readings = match diagnosis.get("readings") {
            Some(Value::List(readings)) => readings.as_slice(),
            _ => &[],
        };
        if let Some(fact) = limit_fact(readings) {
            diagnosis.set("usage_limit", fact);
        }
    }
    Ok(WorkerResult {
        outcome,
        returncode: ran.exit_code,
        fields: vec![
            ("session_id", Value::None),
            ("is_error", Value::Bool(outcome != SUCCESS)),
            ("subtype", string(subtype)),
            ("terminal_reason", Value::None),
            ("stop_reason", Value::None),
            ("result", string(message)),
            ("num_turns", Value::None),
            ("permission_denials", Value::None),
            ("total_cost_usd", Value::None),
            (
                "duration_ms",
                Value::int(i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)),
            ),
        ],
        stdout: String::from_utf8_lossy(&ran.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&ran.stderr).into_owned(),
        raw_json: None,
        stream_diagnosis: Some(Value::Dict(diagnosis.facts().to_vec())),
        owned_processes_seen: None,
    })
}
