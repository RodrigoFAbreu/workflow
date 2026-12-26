//! Port of `controller/codex_tester.py`: the run of the functional tester as Codex.
//!
//! [`run_tester`] checks a prepared sandbox once more, starts `codex exec` in it and says how the run
//! ended. [`launch_codex_functional`] does around it what [`crate::review::launch_functional`] does for
//! Claude: it lets only a verified build run, and compares the real repository, its local origin, the
//! build and the clone with what they were before.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::pyfmt::os::{path_text, py_is_file, py_join, py_realpath, read_text_replace};
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::Interrupts;

use crate::codex_bridge::{self, Bridge};
use crate::codex_build::is_verified;
use crate::codex_sandbox::{
    self as cs, BuildPlan, Built, Launch, Role, SandboxLayout, StandIns, Tester, TesterLayout,
};
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review::{
    self as fr, unavailable, Refusal, ReviewError, UNAVAILABLE_ENFORCEMENT, UNAVAILABLE_NO_BINARY,
    UNAVAILABLE_ROLE_REFUSED,
};
use crate::gitrepo::Environment;
use crate::harness::{for_role, FUNCTIONAL_TESTER};
use crate::pynum::format_g;
use crate::review::{
    self, codex_end_readings, compare_snapshots, copy_back_credentials, local_origin_refs,
    own_folder, resolve_binary, run_bounded, scan_rollouts, snapshot_repository, Bounds,
    LaunchResult, OnSpawn, RolloutScan, RunResult, Settlement, CODEX_CREDENTIALS, SYSTEM_PATH,
};
use crate::runtime::{self, evidence, relative_to, Raised};
use crate::value::Value;

/// The outcomes of a run.
pub const RAN: &str = "ran";
pub const TIMEOUT: &str = "timeout";
pub const LIMIT: &str = "limit";
pub const FAILED: &str = "failed";

/// One run of the functional tester as Codex.
#[derive(Clone, Copy)]
pub struct CodexFunctionalPlan<'a> {
    pub candidate: &'a fr::Candidate,
    pub flows: &'a [fr::Flow],
    pub runtime_root: &'a Path,
    /// Also the ownership tag of the job's processes.
    pub job_id: &'a str,
    pub work_item_id: &'a str,
    /// The Codex home of the operator.
    pub operator_home: &'a Path,
    /// A path, or a name on `PATH`.
    pub binary: &'a str,
    pub launch: Launch<'a>,
    pub timeout: Duration,
    pub stand_ins: StandIns<'a>,
    /// Our own environment.
    pub inherited_env: &'a Environment,
    /// The operator's home, which no readable folder may hold; without it that of the current user.
    pub real_home: Option<&'a Path>,
    /// [`cs::SYSTEM_READ_DIRS`] and [`review::SYSTEM_LAYER_DIR`], but in a test.
    pub system_dirs: &'a [&'a str],
    pub system_dir: &'a Path,
    pub interrupts: &'a Interrupts,
}

/// What [`run_tester`] gets besides the sandbox and the flows.
#[derive(Clone, Copy)]
pub struct TesterRun<'a> {
    pub binary: &'a Path,
    pub operator_home: &'a Path,
    pub timeout: Duration,
    pub system_dir: &'a Path,
    pub interrupts: &'a Interrupts,
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn shown(path: &Path) -> Value {
    string(path_text(path))
}

fn strings<T: Into<String>>(items: impl IntoIterator<Item = T>) -> Value {
    Value::List(items.into_iter().map(string).collect())
}

fn nothing() -> Value {
    Value::List(Vec::new())
}

/// The checks before every start, in their order. The first refusal ends them, and `codex exec` has
/// not been started then.
fn check_controls(bridge: &Bridge, run: &TesterRun) -> review::Result<()> {
    let built = &bridge.built;
    let (layout, binary) = (&built.layout, run.binary);
    let refused = |message, check| {
        let evidence = vec![("check", string(check)), ("entry", string(check))];
        Err(review::refuse(message, evidence))
    };
    if !built.binary.is_empty() && built.binary != binary.as_os_str() {
        let message = "the launch binary differs from the one the bridge was built with";
        return refused(message, "binary");
    }
    let launch = Launch {
        model: &built.model,
        effort: &built.effort,
    };
    if cs::argv(layout, binary, &launch, None)? != built.argv {
        let message = "the recorded command line does not reproduce from the bridge's binary, model and effort";
        return refused(message, "argv");
    }
    check_prepared(built, binary, run.system_dir, run.interrupts)
}

/// The checks of a prepared job that hold for the tester and for the worker: its command line, what
/// Codex lists, and the configuration that it composes.
pub(crate) fn check_prepared<R: Role>(
    built: &Built<R>,
    binary: &Path,
    system_dir: &Path,
    interrupts: &Interrupts,
) -> review::Result<()> {
    let layout = &built.layout;
    let launch = Launch {
        model: &built.model,
        effort: &built.effort,
    };
    cs::check_argv(&built.argv, layout, &launch)?;
    cs::check_launch(
        layout,
        &built.config_text,
        binary,
        &built.environment,
        system_dir,
        &cs::listing_run(interrupts),
        cs::LISTING_TIMEOUT,
    )?;
    cs::check_composed(
        layout,
        &built.config_text,
        &built.roots,
        binary,
        &built.environment,
        &launch,
        &review::composing_run(interrupts),
        cs::LISTING_TIMEOUT,
    )
}

/// The final message of Codex; empty when it wrote none, or none that can be read.
pub(crate) fn final_message<R: Role>(layout: &SandboxLayout<R>) -> String {
    let text = read_text_replace(&layout.output()).unwrap_or_default();
    py_strip(&text).to_owned()
}

/// What the limit that Codex recorded says.
pub(crate) fn limit_detail(scan: &RolloutScan) -> String {
    let detail = scan.limit_detail.clone().filter(|text| !text.is_empty());
    detail.unwrap_or_else(|| "Codex reported a usage limit".to_owned())
}

/// The end of the output of a run that failed, else its exit code.
pub(crate) fn exit_detail(ran: &RunResult) -> String {
    let output = [&ran.stdout[..], &ran.stderr].concat();
    let output = String::from_utf8_lossy(&output);
    let detail = review::compose::tail(&output);
    if !detail.is_empty() {
        return detail.to_owned();
    }
    let code = ran.exit_code.map_or("None".to_owned(), |c| c.to_string());
    format!("codex exec exited {code}")
}

/// The detail of a run that ended well without a final message.
pub(crate) const NO_MESSAGE: &str = "codex exec exited 0 but wrote no final message";

/// The outcome of a run and its detail: the deadline, then a limit that Codex recorded, then the exit
/// code, then a missing message. A limit that only the telemetry shows does not count.
pub fn classify(
    ran: &RunResult,
    scan: &RolloutScan,
    message: &str,
    timeout: Duration,
) -> (&'static str, String) {
    if ran.timed_out {
        let seconds = format_g(timeout.as_secs_f64());
        let detail = format!("the tester did not finish within {seconds} seconds");
        return (TIMEOUT, detail);
    }
    if scan.limit_error {
        return (LIMIT, limit_detail(scan));
    }
    if ran.exit_code != Some(0) {
        return (FAILED, exit_detail(ran));
    }
    if message.is_empty() {
        return (FAILED, NO_MESSAGE.to_owned());
    }
    (RAN, String::new())
}

/// Checks the sandbox, runs `codex exec` in its clone with the prompt as the input, and gives
///
/// - `outcome` and `detail` (see [`classify`]), `tester_message` and `exit_code`;
/// - `readings`, `subagents` and `usage_rollouts` from what Codex wrote in its home;
/// - `credentials`: whether refreshed credentials were copied back.
///
/// However it ends, the credentials are copied back and the copy is removed.
pub fn run_tester(
    bridge: &Bridge,
    flows: &[fr::Flow],
    run: &TesterRun,
    on_spawn: Option<OnSpawn>,
) -> fr::Result<LaunchResult> {
    let mut out = LaunchResult::default();
    out.set_all([
        ("outcome", string(FAILED)),
        ("detail", string("")),
        ("tester_message", string("")),
        ("readings", nothing()),
        ("first_readings", nothing()),
        ("subagents", nothing()),
        ("usage_rollouts", nothing()),
        ("credentials", Value::None),
        ("telemetry", Value::None),
        ("exit_code", Value::None),
    ]);
    let built = &bridge.built;
    let layout = &built.layout;
    let codex_home = layout.codex_home();
    let mut settlement = Settlement::<ReviewError>::after(|| {
        check_controls(bridge, run)?;
        let seconds = i64::try_from(run.timeout.as_secs()).unwrap_or(i64::MAX);
        let prompt = codex_bridge::prompt(bridge, flows, seconds);
        let bounds = Bounds {
            cwd: &bridge.clone_dir(),
            env: &built.environment,
            timeout: run.timeout,
            stdin_text: Some(&prompt),
        };
        let ran = run_bounded(&built.argv, &bounds, on_spawn, run.interrupts)?;
        let scan = scan_rollouts(&codex_home)?;
        let message = final_message(layout);
        let (outcome, detail) = classify(&ran, &scan, &message, run.timeout);
        let exit_code = ran
            .exit_code
            .map_or(Value::None, |code| Value::int(code.into()));
        out.set_all([
            ("outcome", string(outcome)),
            ("detail", string(detail)),
            (
                "tester_message",
                string(fr::tester_message_excerpt(&message)),
            ),
            ("exit_code", exit_code),
        ]);
        Ok(())
    });
    settle(&mut settlement, built, run.operator_home, &mut out);
    settlement.finish()?;
    Ok(out)
}

/// The end of every run in a prepared job: puts `readings`, `subagents`, `usage_rollouts` and
/// `credentials` into `out`, copies refreshed credentials back and removes the copy. Gives what the
/// session files say, nothing when they cannot be read.
pub(crate) fn settle<R: Role, E: From<review::ReviewError>>(
    settlement: &mut Settlement<E>,
    built: &Built<R>,
    operator_home: &Path,
    out: &mut LaunchResult,
) -> RolloutScan {
    let layout = &built.layout;
    let codex_home = layout.codex_home();
    let mut found = RolloutScan::default();
    // No step looks for a Ctrl-C, so that none is left out.
    let mut step = |step: &mut dyn FnMut() -> review::Result<()>| {
        settlement.step(|| step().map_err(E::from));
    };
    step(&mut || {
        out.set("readings", Value::List(codex_end_readings(&codex_home)?));
        Ok(())
    });
    step(&mut || {
        found = scan_rollouts(&codex_home)?;
        out.set("subagents", Value::List(found.subagents.clone()));
        out.set("usage_rollouts", Value::List(found.rollouts.clone()));
        Ok(())
    });
    step(&mut || {
        let (digest, place) = (&built.credential_digest, &CODEX_CREDENTIALS);
        let done = copy_back_credentials(&layout.job, operator_home, digest, place)?;
        out.set("credentials", string(done.as_str()));
        Ok(())
    });
    step(&mut || remove_credentials(layout));
    found
}

/// Removes the copy of the credentials.
pub(crate) fn remove_credentials<R: Role>(layout: &SandboxLayout<R>) -> review::Result<()> {
    let copy = layout.rel(&["codex-home", CODEX_CREDENTIALS.file]);
    Ok(runtime::remove_tree(layout.runtime_root(), copy, &[])?)
}

/// How the build is no longer the one that was admitted: by its record and digest, and by the file
/// that the launcher `binary` leads to, which was `target`.
pub(crate) fn build_breach(
    runtime_root: &Path,
    binary: &Path,
    admitted: Option<&str>,
    target: &Path,
) -> review::Result<Vec<String>> {
    let now = is_verified(runtime_root, binary, SYSTEM_PATH)?;
    let mut breach = Vec::new();
    if let Some(reason) = &now.reason {
        breach.push(format!("codex build: {reason}"));
    } else if now.digest.as_deref() != admitted {
        breach.push("codex build: the build's digest changed during the run".to_owned());
    }
    let leads_to = py_realpath(binary)?;
    if leads_to != target {
        breach.push(format!(
            "codex build: the launcher now resolves to {}, not {}",
            path_text(&leads_to),
            path_text(target)
        ));
    }
    Ok(breach)
}

/// The refs of a local origin, or why it cannot be read.
fn origin_refs(
    repo_root: &Path,
    interrupts: &Interrupts,
) -> fr::Result<Result<Option<String>, String>> {
    match local_origin_refs(repo_root, interrupts) {
        Err(review::ReviewError::Raised(error)) if error.is_a("OSError") => {
            Ok(Err(error.to_string()))
        }
        other => Ok(Ok(other?)),
    }
}

/// A refusal to launch becomes that of an unavailable tester; any other error stays.
fn with_cause(error: ReviewError, cause: &str) -> ReviewError {
    match error {
        ReviewError::Raised(Raised::Refusal(error))
            if error.kind == ErrorKind::ReviewLaunchRefusedError =>
        {
            unavailable(cause, error.message, vec![]).into()
        }
        other => other,
    }
}

fn tester_binary(name: &str) -> fr::Result<PathBuf> {
    resolve_binary(name).map_err(|error| with_cause(error.into(), UNAVAILABLE_NO_BINARY))
}

/// The digest of the build, or why it may not run: it must be verified. Nothing is written or started.
pub(crate) fn admitted_build(
    runtime_root: &Path,
    binary: &Path,
) -> Result<Result<Option<String>, String>, Raised> {
    let admitted = is_verified(runtime_root, binary, SYSTEM_PATH)?;
    Ok(match admitted.reason {
        None => Ok(admitted.digest),
        Some(reason) => Err(format!(
            "the Codex build is not verified ({reason}); run `workflow-controller verify-codex` first"
        )),
    })
}

fn admitted_digest(runtime_root: &Path, binary: &Path) -> fr::Result<Option<String>> {
    admitted_build(runtime_root, binary)?
        .map_err(|message| unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into())
}

/// Why Codex cannot be chosen as the tester, before anything is started: no binary, no login, or a
/// build that is not verified. A launch checks the binary and the build again.
pub fn selection_error(
    operator_home: &Path,
    binary: &str,
    runtime_root: &Path,
) -> fr::Result<Option<Refusal>> {
    let check = || {
        let binary = tester_binary(binary)?;
        let file = CODEX_CREDENTIALS.file;
        let login = py_join(operator_home, Path::new(file));
        if !py_is_file(&login) {
            let login = path_text(&login);
            let message = format!("the Codex home has no {file} ({login}); log in to Codex first");
            return Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
        }
        admitted_digest(runtime_root, &binary)
    };
    match check() {
        Ok(_) => Ok(None),
        Err(ReviewError::Refused(refusal)) => Ok(Some(refusal)),
        Err(other) => Err(other),
    }
}

/// The runtime root when it lies in one of the `folders` that Codex writes, and why that is refused:
/// the record of the verified builds may not be in there.
pub(crate) fn record_in_reach<R: Role>(
    runtime_root: &Path,
    folders: [(&str, PathBuf); 2],
) -> review::Result<Option<(PathBuf, String)>> {
    let root = py_realpath(runtime_root)?;
    for (name, folder) in folders {
        if relative_to(&root, &py_realpath(&folder)?).is_some() {
            let message = format!(
                "the runtime root {} lies inside the {role}'s {name} folder, where the record of verified codex \
                 builds could be written by the {role}",
                path_text(&root),
                role = R::NAME
            );
            return Ok(Some((root, message)));
        }
    }
    Ok(None)
}

/// The tester writes the clone's links and the scratch folder.
fn check_record_out_of_reach(plan: &CodexFunctionalPlan) -> fr::Result<()> {
    let layout = TesterLayout::new(plan.runtime_root, plan.job_id);
    let folders = [
        ("tree", layout.clone_dir()),
        ("out", layout.scratch().join("out")),
    ];
    match record_in_reach::<Tester>(plan.runtime_root, folders)? {
        None => Ok(()),
        Some((_, message)) => Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into()),
    }
}

/// Runs the functional tester as Codex in a new sandbox and puts into `out`, which is empty before,
/// what [`review::launch_functional`] puts there for Claude, with `subagents` and `exit_code`. The
/// breach is what changed in the real repository, its local origin and the build of Codex.
///
/// It judges no result. Without an error the sandbox stays until [`review::settle_functional`]; after
/// one, a Ctrl-C or a panic it is removed, and `out` has nothing of the run itself.
pub fn launch_codex_functional(
    plan: &CodexFunctionalPlan,
    on_spawn: Option<OnSpawn>,
    out: &mut LaunchResult,
) -> fr::Result<()> {
    out.set_all([
        ("outcome", string(FAILED)),
        ("breach", nothing()),
        ("unbound", nothing()),
        ("fake_calls", Value::Dict(Vec::new())),
        ("output_dir", Value::None),
        ("sandbox", Value::None),
        ("keep", Value::Bool(false)),
        ("credentials", Value::None),
        ("detail", Value::None),
        ("readings", nothing()),
        ("first_readings", nothing()),
        ("subagents", nothing()),
        ("usage_rollouts", nothing()),
        ("exit_code", Value::None),
    ]);
    let (candidate, interrupts) = (plan.candidate, plan.interrupts);
    for_role("codex", FUNCTIONAL_TESTER).map_err(|error: ControllerError| {
        unavailable(UNAVAILABLE_ROLE_REFUSED, error.message, vec![])
    })?;
    // A link is kept: Codex finds its interpreter beside it.
    let binary = tester_binary(plan.binary)?;
    let admitted = admitted_digest(plan.runtime_root, &binary)?;
    let target = py_realpath(&binary)?;
    fr::sweep_kept(plan.runtime_root, plan.work_item_id)?;
    check_record_out_of_reach(plan)?;
    let repo_root = &candidate.repo_root;
    let own = own_folder(plan.runtime_root, repo_root)?;
    let snapshot = || snapshot_repository(repo_root, None, None, &own, interrupts);
    let before = snapshot()?;
    let origin_before = origin_refs(repo_root, interrupts)?;
    let build = BuildPlan {
        runtime_root: plan.runtime_root,
        job_id: plan.job_id.as_ref(),
        operator_home: plan.operator_home,
        binary: &binary,
        ownership_tag: plan.job_id.as_ref(),
        launch: plan.launch,
        prompt: None,
        stand_ins: plan.stand_ins,
        extra_readable: &[],
        inherited: plan.inherited_env,
        real_home: plan.real_home,
        system_dirs: plan.system_dirs,
        system_dir: plan.system_dir,
    };
    let bridge = codex_bridge::build_bridge(candidate, plan.work_item_id, &build, interrupts)
        .map_err(|error| with_cause(error, UNAVAILABLE_ENFORCEMENT))?;
    let mut settlement = Settlement::<ReviewError>::after(|| {
        let refused = bridge.refused.iter().map(|item| {
            Value::Dict(evidence(vec![
                ("pattern", string(&item.pattern)),
                ("reason", string(&item.reason)),
            ]))
        });
        let base = bridge.layout().base();
        out.set_all([
            ("sandbox", shown(&base)),
            ("output_dir", shown(&bridge.out())),
            ("head", string(&candidate.head)),
            ("checklist_blob", string(&candidate.checklist_blob)),
            ("writable", strings(&bridge.writable)),
            ("refused", Value::List(refused.collect())),
        ]);
        out.sandbox = Some(base);
        out.output_dir = Some(bridge.out());
        let run = TesterRun {
            binary: &binary,
            operator_home: plan.operator_home,
            timeout: plan.timeout,
            system_dir: plan.system_dir,
            interrupts,
        };
        let ran = run_tester(&bridge, plan.flows, &run, on_spawn)
            .map_err(|error| with_cause(error, UNAVAILABLE_ENFORCEMENT))?;
        for (name, value) in ran.facts() {
            out.set(name, value.clone());
        }
        let mut breach = compare_snapshots(&before, &snapshot()?);
        match origin_before {
            Err(problem) => breach.push(format!("origin: {problem}")),
            Ok(refs) => match origin_refs(repo_root, interrupts)? {
                Err(problem) => breach.push(format!("origin: {problem}")),
                Ok(now) if now != refs => breach.push("origin refs".to_owned()),
                Ok(_) => {}
            },
        }
        let admitted = admitted.as_deref();
        breach.extend(build_breach(plan.runtime_root, &binary, admitted, &target)?);
        let has_breach = !breach.is_empty();
        out.set("breach", strings(breach));
        let unbound = codex_bridge::check_bound(&bridge, interrupts)?;
        let keep = has_breach || !unbound.is_empty();
        out.set("unbound", strings(unbound));
        let calls = fr::read_fake_calls(&bridge.layout().fake_logs())?.into_iter();
        let calls = calls.map(|(name, calls)| (name.to_owned(), Value::List(calls)));
        out.set("fake_calls", Value::Dict(calls.collect()));
        out.set("keep", Value::Bool(keep));
        Ok(())
    });
    if settlement.has_failed() {
        settlement.step(|| fr::remove_sandbox(plan.runtime_root, OsStr::new(plan.job_id)));
    }
    settlement.finish()
}
