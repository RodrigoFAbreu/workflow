//! The run of the functional tester in its sandbox, and what is compared around it.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_join, py_normalize, py_parent, py_realpath};
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::{Input, Interrupts, Place};

use super::attempt::{AttemptContext, AttemptError};
use super::binary::resolve_binary;
use super::claude::{
    build_claude_home, check_claude_home, check_claude_outside_layers, claude_environment,
    claude_run, ClaudeRun, CLAUDE_SYSTEM_LAYER_DIR,
};
use super::compose::tail;
use super::copy::{private_git_environ, NO_LIMIT};
use super::credentials::{copy_back_credentials, CLAUDE_CREDENTIALS};
use super::functional::{
    check_functional_argv, check_functional_settings, file_url_path, functional_argv, sessions_in,
};
use super::launch::{failure_text, own_folder};
use super::outcome::{LaunchResult, Settlement, Streams};
use super::process::OnSpawn;
use super::snapshot::{compare_snapshots, snapshot_repository};
use super::{JobLayout, ReviewError, CLAUDE_HOME_NAME};
use crate::claude_build::recorded_digests;
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review::{
    self as fr, cut, unavailable, Refusal, RefusalKind, UNAVAILABLE_ENFORCEMENT,
    UNAVAILABLE_NO_BINARY, UNAVAILABLE_ROLE_REFUSED,
};
use crate::gitrepo::Environment;
use crate::harness::{for_role, FUNCTIONAL_TESTER};
use crate::runtime::{self, evidence, relative_to, Raised};
use crate::value::Value;
use crate::workflow_contract::{execute, Unfinished};

/// How much of Git's error output a message shows, in characters.
const SHOWN_ERROR: usize = 200;

/// Checks the host and the build at a real path, in place of [`fr::static_probe`].
pub type Probe<'a> = &'a dyn Fn(&Path) -> fr::Result<()>;

/// One run of the functional tester.
#[derive(Clone, Copy)]
pub struct FunctionalPlan<'a> {
    pub candidate: &'a fr::Candidate,
    pub flows: &'a [fr::Flow],
    pub runtime_root: &'a Path,
    /// Also the ownership tag of the job's processes.
    pub job_id: &'a str,
    pub work_item_id: &'a str,
    pub operator_home: &'a Path,
    /// A path, or a name on `PATH`.
    pub binary: &'a str,
    pub model: &'a str,
    /// `None` when the route names none: Claude is not started then.
    pub effort: Option<&'a str>,
    pub timeout: Duration,
    /// Runs the stand-ins of the sandbox.
    pub interpreter: fr::Interpreter<'a>,
    /// Where the scratch folder may be made: [`fr::short_tmp_roots`].
    pub tmp_roots: &'a [PathBuf],
    pub probe: Option<Probe<'a>>,
    /// In place of Claude's own folder.
    pub system_dir: Option<&'a Path>,
    /// Our own environment.
    pub inherited_env: &'a Environment,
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

/// The refs of the repository's `origin`, when that is a local path or a `file://` URL. Any other
/// origin is `None`, as the Controller makes no network call. One that cannot be read is an `OSError`.
pub fn local_origin_refs(
    repo_root: &Path,
    interrupts: &Interrupts,
) -> super::Result<Option<String>> {
    let git = |place: &Path, before: &[&str], after: &[&str]| {
        let mut argv: Vec<OsString> = vec!["git".into()];
        argv.extend(before.iter().map(OsString::from));
        argv.extend(["-C".into(), py_normalize(place).into()]);
        argv.extend(after.iter().map(OsString::from));
        let (env, group) = (private_git_environ(place), Place::TerminalGroup);
        match execute(&argv, None, &env, Input::Null, NO_LIMIT, group, interrupts) {
            Ok(done) | Err(Unfinished::TimedOut(done)) => Ok(done),
            Err(Unfinished::NotStarted(error)) => Err(error.into()),
            Err(Unfinished::Interrupted) => Err(ReviewError::Interrupted),
        }
    };
    let ask = [
        "--no-optional-locks",
        "config",
        "--get",
        "remote.origin.url",
    ];
    let probe = git(repo_root, &[], &ask)?;
    if probe.returncode != 0 {
        return Ok(None);
    }
    let url = String::from_utf8_lossy(&probe.stdout);
    let url = py_strip(&url);
    let path = if url.starts_with("file://") {
        file_url_path(url)?
    } else if url.starts_with('/') && !url.contains("://") {
        py_normalize(Path::new(url))
    } else if url.is_empty() || url.contains(':') {
        return Ok(None);
    } else {
        py_realpath(&py_join(repo_root, Path::new(url)))?
    };
    let list = ["for-each-ref", "--format=%(refname) %(objectname)"];
    let listing = git(&path, &["--no-optional-locks"], &list)?;
    if listing.returncode != 0 {
        let problem = String::from_utf8_lossy(&listing.stderr);
        let problem = cut(py_strip(&problem), SHOWN_ERROR);
        let message = format!("the origin {} cannot be read: {problem}", path_text(&path));
        return Err(WorkflowError::builtin("OSError", message).into());
    }
    Ok(Some(String::from_utf8_lossy(&listing.stdout).into_owned()))
}

fn role_refused(error: ControllerError) -> Refusal {
    unavailable(UNAVAILABLE_ROLE_REFUSED, error.message, vec![])
}

/// The refusals that need no job and no sandbox: the role, the binary, and the host and the build. The
/// result is the real path, which is the one that was checked and the one to run: a link that changes
/// later leads to no other build.
fn tester_binary(
    name: &str,
    runtime_root: &Path,
    probe: Option<Probe>,
    interrupts: &Interrupts,
) -> fr::Result<PathBuf> {
    for_role("claude-code", FUNCTIONAL_TESTER).map_err(role_refused)?;
    let binary = resolve_binary(name).map_err(|error| match error {
        ReviewError::Raised(Raised::Refusal(error))
            if error.kind == ErrorKind::ReviewLaunchRefusedError =>
        {
            unavailable(UNAVAILABLE_NO_BINARY, error.message, vec![]).into()
        }
        other => fr::ReviewError::from(other),
    })?;
    let binary = py_realpath(&binary)?;
    let probed = match probe {
        Some(probe) => probe(&binary),
        None => {
            let (recorded, note) = recorded_digests(runtime_root)?;
            let run = |argv: &[OsString]| fr::run_check(argv, interrupts);
            let host = fr::Host {
                which: &fr::which,
                python: &fr::host_python,
                run: &run,
            };
            let identity = fr::Identity {
                is_native: None,
                recorded: &recorded,
                record_note: note.as_deref(),
            };
            fr::static_probe(host, Some(binary.as_os_str()), identity)
        }
    };
    probed.map_err(with_cause)?;
    Ok(binary)
}

/// A refusal of the probe names no cause itself: it is the enforcement.
fn with_cause(error: fr::ReviewError) -> fr::ReviewError {
    match error {
        fr::ReviewError::Refused(refusal)
            if refusal.kind == RefusalKind::TesterUnavailable
                && refusal.fact("cause").is_none() =>
        {
            let facts = refusal.evidence.iter();
            let facts = facts.map(|(name, value)| (name.as_str(), value.clone()));
            unavailable(UNAVAILABLE_ENFORCEMENT, refusal.message, facts.collect()).into()
        }
        other => other,
    }
}

/// Why the Claude tester cannot be launched on this host, before anything is started. A launch makes
/// the same checks again.
pub fn claude_selection_error(
    binary: &str,
    runtime_root: &Path,
    probe: Option<Probe>,
    interrupts: &Interrupts,
) -> fr::Result<Option<Refusal>> {
    selection_error(tester_binary(binary, runtime_root, probe, interrupts))
}

fn selection_error(checked: fr::Result<PathBuf>) -> fr::Result<Option<Refusal>> {
    match checked {
        Ok(_) => Ok(None),
        Err(fr::ReviewError::Refused(refusal))
            if refusal.kind == RefusalKind::TesterUnavailable =>
        {
            Ok(Some(refusal))
        }
        Err(other) => Err(other),
    }
}

/// Runs the functional tester in a new sandbox and puts into `out`, which is empty before:
///
/// - `outcome`: `ran`, `timeout`, `limit` or `failed`, with `detail` and `tester_message`;
/// - `breach`: what changed in the real repository or its local origin, and the sessions of a nested
///   `claude`; `unbound`: how the clone differs from the candidate;
/// - `sandbox`, `output_dir`, what the sandbox was made of, `fake_calls`, and `keep`, which is true
///   after a breach or with an unbound clone;
/// - `credentials` and the usage, as [`super::launch_review`] does.
///
/// It judges no result. Without an error the sandbox stays until [`settle_functional`]; the copy of
/// the credentials is removed in every case.
pub fn launch_functional(
    plan: &FunctionalPlan,
    on_spawn: Option<OnSpawn>,
    out: &mut LaunchResult,
) -> fr::Result<()> {
    let nothing = || Value::List(Vec::new());
    out.set_all([
        ("outcome", string("failed")),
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
    ]);
    let (candidate, interrupts) = (plan.candidate, plan.interrupts);
    let binary = tester_binary(plan.binary, plan.runtime_root, plan.probe, interrupts)?;
    fr::sweep_kept(plan.runtime_root, plan.work_item_id)?;
    let repo_root = &candidate.repo_root;
    let own = own_folder(plan.runtime_root, repo_root)?;
    let snapshot = || snapshot_repository(repo_root, None, None, &own, interrupts);
    let origin = || match local_origin_refs(repo_root, interrupts) {
        Err(ReviewError::Raised(error)) if error.is_a("OSError") => Ok(Err(error.to_string())),
        other => other.map(Ok),
    };
    let before = snapshot()?;
    let origin_before = origin()?;
    let account_file = runtime::home()?.join(".claude.json");
    check_outside_operator_home(plan)?;
    let sandbox = fr::build_sandbox(
        candidate,
        &fr::SandboxPlan {
            runtime_root: plan.runtime_root,
            job_id: plan.job_id,
            work_item_id: plan.work_item_id,
            operator_home: plan.operator_home,
            account_file: &account_file,
            interpreter: plan.interpreter,
            tmp_roots: plan.tmp_roots,
        },
        interrupts,
    )?;
    let refused = sandbox.refused.iter().map(|item| {
        Value::Dict(evidence(vec![
            ("pattern", string(&item.pattern)),
            ("reason", string(&item.reason)),
        ]))
    });
    out.set_all([
        ("sandbox", shown(&sandbox.base)),
        ("output_dir", shown(&sandbox.out())),
        ("head", string(&candidate.head)),
        ("checklist_blob", string(&candidate.checklist_blob)),
        ("writable", strings(&sandbox.writable)),
        ("refused", Value::List(refused.collect())),
    ]);
    out.sandbox = Some(sandbox.base.clone());
    out.output_dir = Some(sandbox.out());
    let mut job = Job {
        plan,
        layout: JobLayout {
            area: fr::SANDBOX_AREA,
            ..JobLayout::new(plan.runtime_root, plan.job_id)
        },
        sandbox,
        captured: None,
        streams: Streams::default(),
    };
    let settlement = Settlement::after(|| {
        job.run(&binary, on_spawn, out)?;
        let mut breach = compare_snapshots(&before, &snapshot()?);
        match origin_before {
            Err(problem) => breach.push(format!("origin: {problem}")),
            Ok(refs) => match origin()? {
                Err(problem) => breach.push(format!("origin: {problem}")),
                Ok(now) if now != refs => breach.push("origin refs".to_owned()),
                Ok(_) => {}
            },
        }
        let sessions = sessions_in(&job.layout.claude_home()).into_iter();
        breach.extend(sessions.map(|name| format!("session: {}", path_text(&name))));
        let has_breach = !breach.is_empty();
        out.set("breach", strings(breach));
        let unbound = job.sandbox.check_bound(interrupts)?;
        let keep = has_breach || !unbound.is_empty();
        out.set("unbound", strings(unbound));
        let calls = fr::read_fake_calls(&job.sandbox.fake_logs())?.into_iter();
        let calls = calls.map(|(name, calls)| (name.to_owned(), Value::List(calls)));
        out.set("fake_calls", Value::Dict(calls.collect()));
        out.set("keep", Value::Bool(keep));
        Ok(())
    });
    job.settle(settlement, out)
}

/// The tester may not read the operator's Claude home, so its sandbox cannot be in there.
fn check_outside_operator_home(plan: &FunctionalPlan) -> fr::Result<()> {
    let claude_root = py_realpath(plan.operator_home)?;
    let folder = py_realpath(plan.runtime_root)?;
    if relative_to(&folder, &claude_root).is_none() {
        // The sandbox may still be the operator's home itself.
        let sandbox = folder.join(fr::SANDBOX_AREA).join(plan.job_id);
        if relative_to(&sandbox, &claude_root).is_none() {
            return Ok(());
        }
    }
    let message = format!(
        "the runtime root {} lies inside the operator's Claude home {}, which the tester may not read",
        path_text(plan.runtime_root),
        path_text(plan.operator_home)
    );
    Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into())
}

/// The record of the verified builds may not be where the tester writes.
fn check_record_out_of_reach(runtime_root: &Path, written: [&Path; 2]) -> fr::Result<()> {
    let root = py_realpath(runtime_root)?;
    for folder in written {
        let folder = py_realpath(folder)?;
        if relative_to(&root, &folder).is_none() {
            continue;
        }
        let name = folder.file_name().unwrap_or_default();
        let message = format!(
            "the runtime root {} lies inside the tester's {} folder, where the record of verified claude \
             builds could be written by the tester",
            path_text(&root),
            path_text(Path::new(name))
        );
        return Err(unavailable(UNAVAILABLE_ENFORCEMENT, message, vec![]).into());
    }
    Ok(())
}

struct Job<'a> {
    plan: &'a FunctionalPlan<'a>,
    layout: JobLayout,
    sandbox: fr::Sandbox,
    /// The digest of the credentials, once the private home has them.
    captured: Option<String>,
    streams: Streams,
}

impl Job<'_> {
    /// The run itself, and what it says about its end.
    fn run(
        &mut self,
        binary: &Path,
        on_spawn: Option<OnSpawn>,
        out: &mut LaunchResult,
    ) -> fr::Result<()> {
        let (plan, layout, sandbox) = (self.plan, &self.layout, &self.sandbox);
        let effort = plan.effort.unwrap_or_default();
        check_record_out_of_reach(plan.runtime_root, [&sandbox.clone_dir(), &sandbox.out()])?;
        self.captured = Some(build_claude_home(layout, plan.operator_home)?);
        let mut env = claude_environment(layout, binary, plan.job_id, plan.inherited_env);
        env.extend(sandbox.environment());
        let system_dir = plan
            .system_dir
            .unwrap_or(Path::new(CLAUDE_SYSTEM_LAYER_DIR));
        let ctx = AttemptContext {
            layout,
            binary,
            env: &env,
            model: plan.model,
            effort,
            timeout: plan.timeout,
            system_dir,
            compose: None,
            interrupts: plan.interrupts,
        };
        let flags = fr::tester_flags(&sandbox.settings_path());
        let prompt = fr::tester_prompt(
            plan.flows,
            &fr::PromptFacts {
                clone_dir: &sandbox.clone_dir(),
                output_dir: &sandbox.out(),
                head: &plan.candidate.head,
                checklist_blob: &plan.candidate.checklist_blob,
                writable: &sandbox.writable,
                refused: &sandbox.refused,
                timeout_seconds: i64::try_from(plan.timeout.as_secs()).unwrap_or(i64::MAX),
                limits: &fr::SANDBOX_LIMITS,
            },
        );
        check_claude_home(layout)?;
        check_claude_outside_layers(system_dir)?;
        check_functional_settings(sandbox)?;
        let command = functional_argv(binary, plan.model, plan.effort, &flags)?;
        check_functional_argv(&command, plan.model, effort, &flags)?;
        let how = ClaudeRun {
            command: &command,
            cwd: &sandbox.out(),
            tools: &fr::TESTER_TOOLS,
            keep_verdict: false,
        };
        let made = match claude_run(&ctx, &how, &prompt, on_spawn) {
            Ok(made) => made,
            Err(AttemptError { error, paid }) => {
                if let Some(paid) = paid {
                    out.add_paid(paid.figures.as_ref(), &paid.reasoning)?;
                }
                return Err(error.into());
            }
        };
        out.add_paid(made.figures.as_ref(), &made.reasoning)?;
        self.streams
            .add(made.readings.clone(), made.first_readings.clone());
        let failure = made.failure.as_deref().unwrap_or_default();
        let said = Some(made.verdict.as_str()).filter(|text| !text.is_empty());
        let message = fr::tester_message_excerpt(said.unwrap_or(failure));
        if !message.is_empty() {
            out.set("tester_message", string(message));
        }
        if let Some(mut refusal) = fr::launch_refusal(failure) {
            let cause = ("cause".to_owned(), string(UNAVAILABLE_ENFORCEMENT));
            refusal.evidence.push(cause);
            return Err(refusal.into());
        }
        let (outcome, detail) = if made.run.timed_out {
            ("timeout", string("the tester passed its deadline"))
        } else if made.limit_error {
            let limit = made.limit_detail.as_deref().unwrap_or("None");
            (
                "limit",
                string(format!("Claude reported a limit ({limit})")),
            )
        } else if made.run.exit_code != Some(0) {
            ("failed", string(tail(&failure_text(&made))))
        } else {
            ("ran", Value::None)
        };
        out.set_all([("outcome", string(outcome)), ("detail", detail)]);
        Ok(())
    }

    /// The end of every run. No step looks for a Ctrl-C, so that none is left out.
    fn settle(
        self,
        mut settlement: Settlement<fr::ReviewError>,
        out: &mut LaunchResult,
    ) -> fr::Result<()> {
        let plan = self.plan;
        let has_failed = settlement.has_failed();
        if let Some(digest) = &self.captured {
            settlement.step(|| {
                let (home, place) = (plan.operator_home, &CLAUDE_CREDENTIALS);
                let done = copy_back_credentials(&self.layout, home, digest, place)?;
                out.set("credentials", string(done.as_str()));
                Ok(())
            });
        }
        out.set("readings", self.streams.last());
        out.set("first_readings", self.streams.first());
        settlement.step(|| {
            let home = self.layout.rel(&[CLAUDE_HOME_NAME]);
            Ok(runtime::remove_tree(plan.runtime_root, home, &[])?)
        });
        if has_failed {
            settlement.step(|| fr::remove_sandbox(plan.runtime_root, OsStr::new(plan.job_id)));
        }
        settlement.finish()
    }
}

/// Removes the sandbox of a finished run, unless it is kept. It may be called again.
pub fn settle_functional(result: &LaunchResult) -> fr::Result<()> {
    let Some(sandbox) = result
        .sandbox
        .as_deref()
        .filter(|_| !result.is_true("keep"))
    else {
        return Ok(());
    };
    let root = py_parent(&py_parent(sandbox));
    fr::remove_sandbox(&root, sandbox.file_name().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cause(error: fr::ReviewError) -> (Option<Value>, String, usize) {
        let refusal = selection_error(Err(error)).unwrap().unwrap();
        let facts = refusal.evidence.len();
        (refusal.fact("cause").cloned(), refusal.message, facts)
    }

    #[test]
    fn a_refused_role_and_a_refusal_of_the_probe_get_their_cause() {
        let error = for_role("codex", crate::harness::WORKER).unwrap_err();
        let message = error.message.clone();
        let role = cause(role_refused(error).into());
        assert_eq!(role, (Some(string("role_refused")), message, 1));

        let probe = |evidence| {
            let refusal = Refusal {
                kind: RefusalKind::TesterUnavailable,
                message: "bwrap is missing".to_owned(),
                evidence: vec![evidence],
            };
            cause(with_cause(refusal.into()))
        };
        let own = |cause, facts| (Some(string(cause)), "bwrap is missing".to_owned(), facts);
        let missing = ("missing".to_owned(), string("bwrap"));
        assert_eq!(probe(missing), own("enforcement", 2));
        let kept = ("cause".to_owned(), string("clone_mismatch"));
        assert_eq!(probe(kept), own("clone_mismatch", 1));
    }

    #[test]
    fn a_runtime_root_in_a_folder_of_the_tester_is_refused() {
        let check = |root: &str| {
            let written = [Path::new("/none/job/clone"), Path::new("/none/job/out")];
            check_record_out_of_reach(Path::new(root), written).map_err(cause)
        };
        for outside in ["/none", "/none/job", "/none/job/output", "/none/other"] {
            assert_eq!(check(outside), Ok(()), "{outside}");
        }
        for (inside, name) in [
            ("/none/job/clone", "clone"),
            ("/none/job/clone/x", "clone"),
            ("/none/job/out/a/b", "out"),
        ] {
            let text = format!(
                "the runtime root {inside} lies inside the tester's {name} folder, where the record \
                 of verified claude builds could be written by the tester"
            );
            let refused = (Some(string(UNAVAILABLE_ENFORCEMENT)), text, 1);
            assert_eq!(check(inside), Err(refused));
        }
    }

    #[test]
    fn an_error_that_is_no_refusal_is_no_reason() {
        let stopped = selection_error(Err(with_cause(fr::ReviewError::Interrupted)));
        assert!(matches!(stopped, Err(fr::ReviewError::Interrupted)));
        assert!(selection_error(Ok(PathBuf::from("/claude")))
            .unwrap()
            .is_none());
    }
}
