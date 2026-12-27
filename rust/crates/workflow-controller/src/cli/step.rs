//! The commands `step`, which takes one step, and `run`, which takes one after the other until
//! something ends it.
//!
//! Between two steps nothing is held: no lock, no reservation. Everything that a step decides from is
//! read anew at its start.

use std::cmp::Ordering;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_exists};

use super::options::{
    functional_options, is_on, round_caps, routing_options, seconds, FunctionalOptions,
    ReviewerOptions,
};
use super::pinned::Pinned;
use super::usage_pause::{interrupted_job_line, mid_job_hold, Gate, UsagePause, LIMIT_STOP_PREFIX};
use super::usage_text::usage_hold_message;
use super::{
    io, Failure, Invocation, Result, EXIT_DECLINED, EXIT_GATE, EXIT_HANDOFF_PENDING,
    EXIT_INCOMPLETE, EXIT_INTERRUPTED, EXIT_MAX_STEPS, EXIT_OK, EXIT_USAGE_PAUSED,
    EXIT_WORKER_FAILED,
};
use crate::codex_sandbox::{StandIns, SYSTEM_READ_DIRS};
use crate::decision::{phase_to_wire, Decision};
use crate::functional_review::{short_tmp_roots, Interpreter};
use crate::gitrepo::subprocess::environ;
use crate::handoff;
use crate::job::{
    self, Planning, Processes, ReviewSettings, Reviewer, RunLog, RunRecord, RunStart, Step,
    StepError, StepHost, Stepped, Tester, TesterHost, TesterProgram, UsageGate, UsageHold,
    DEFAULT_PERMISSION_MODE, REASON_CLOSED_OUT_RELEASED, STATUS_DECLINED, STATUS_FAILED,
    STATUS_FINISHED, STATUS_GATE_BLOCKED, STATUS_HANDOFF_PENDING, STATUS_INCOMPLETE,
    STATUS_INTERRUPTED, TERMINAL_STATUSES,
};
use crate::managed_repo::ManagedRepository;
use crate::pynum::Num;
use crate::review::{self, SYSTEM_LAYER_DIR};
use crate::routing::{ResolvedRoute, RoutingOptions};
use crate::runtime::{self, evidence};
use crate::settings::EffectiveSettings;
use crate::value::Value;
use crate::worker;

/// The option `--pause-file` works only while this variable is `1`.
const TEST_HOOKS_ENV: &str = "WORKFLOW_CONTROLLER_TEST_HOOKS";
const PAUSE_POLL: Duration = Duration::from_millis(50);

/// A run ends when so many of its jobs in a row met the usage limit.
const LIMIT_ATTEMPTS: u32 = 3;

/// How a step ended, when it did not end with an error.
enum Outcome {
    /// A newer generation of the Controller takes over. Nothing ran.
    Handoff,
    /// There is nothing to do.
    NoAction,
    /// The record of its job.
    Record(Value),
    /// The usage budget admits no job. Nothing ran.
    Held(UsageHold),
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn dict(fields: Vec<(&str, Value)>) -> Value {
    Value::Dict(evidence(fields))
}

fn now_ns() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_nanos() as u64)
}

fn has_status(record: &Value, status: &str) -> bool {
    matches!(record.get("status"), Some(Value::Str(found)) if found == status)
}

/// The exit code for the status of a step's job.
fn status_exit_code(record: &Value) -> Result<u8> {
    let status = match record.get("status") {
        Some(Value::Str(status)) => status.as_str(),
        _ => "",
    };
    Ok(match status {
        STATUS_INTERRUPTED => {
            let fact = record.get("usage_limit").unwrap_or(&Value::None);
            if job::usage_limit_valid(fact) {
                EXIT_USAGE_PAUSED
            } else {
                EXIT_INTERRUPTED
            }
        }
        STATUS_GATE_BLOCKED => EXIT_GATE,
        STATUS_DECLINED => EXIT_DECLINED,
        STATUS_HANDOFF_PENDING => EXIT_HANDOFF_PENDING,
        STATUS_FAILED => EXIT_WORKER_FAILED,
        STATUS_INCOMPLETE => EXIT_INCOMPLETE,
        STATUS_FINISHED => EXIT_OK,
        // A job that has not ended must never pass for a success.
        other => return Err(WorkflowError::builtin("KeyError", format!("'{other}'")).into()),
    })
}

/// `_controller_settings_block`: the settings in force, for the record of a job.
fn settings_block(settings: &EffectiveSettings) -> Value {
    let sources = settings.sources.iter();
    let sources = sources.map(|(key, source)| (key.clone(), text(*source)));
    dict(vec![
        ("path", text(path_text(&settings.path))),
        (
            "sha256",
            settings.sha256.clone().map_or(Value::None, Value::Str),
        ),
        ("values", Value::Dict(settings.values.clone())),
        ("sources", Value::Dict(sources.collect())),
    ])
}

/// `_classify_jobs`: the ids of the jobs that have ended, and of those that have not.
fn classify_jobs(runtime_root: &Path) -> Result<(Vec<String>, Vec<String>)> {
    let (mut complete, mut open) = (Vec::new(), Vec::new());
    for path in job::job_file_paths(runtime_root) {
        let record = runtime::read_json(&path)?.filter(Value::truthy);
        let record = record.unwrap_or_else(|| dict(Vec::new()));
        let ended = match job::get(&record, "status")? {
            Value::Str(status) => TERMINAL_STATUSES.contains(&status.as_str()),
            _ => false,
        };
        let id = path_text(Path::new(path.file_stem().unwrap_or_default()));
        if ended { &mut complete } else { &mut open }.push(id);
    }
    Ok((complete, open))
}

/// `_next_generation_command`: `repo` is the argument as the user gave it.
fn next_generation_command(runtime_root: &Path, repo: &str) -> String {
    let root = path_text(runtime_root);
    format!("workflow-controller --runtime-dir {root} run {repo}")
}

fn reviewer(options: &ReviewerOptions) -> Reviewer<'_> {
    Reviewer {
        harness: &options.harness,
        model: &options.model,
        effort: &options.effort,
        timeout_seconds: options.timeout_seconds,
        operator_home: &options.operator_home,
        binary: &options.binary,
        brief: options.brief.as_deref(),
    }
}

fn tester(options: &FunctionalOptions) -> Tester<'_> {
    Tester {
        claude: TesterProgram {
            operator_home: &options.claude_home,
            binary: review::CLAUDE.default_binary,
        },
        codex: TesterProgram {
            operator_home: &options.codex_home,
            binary: review::CODEX.default_binary,
        },
        timeout_seconds: options.timeout_seconds,
        host_rerun: options.host_rerun,
    }
}

/// What a decision without an action says in the log of the run.
fn no_action_event(decision: &Decision) -> Value {
    let mut fields = vec![
        (
            "observed_phase",
            text(phase_to_wire(&decision.observed_phase)),
        ),
        ("reason", text(&decision.reason)),
    ];
    if decision.reason == REASON_CLOSED_OUT_RELEASED {
        let release = decision.evidence.first();
        fields.push(("release", release.map_or(Value::None, text)));
    }
    dict(fields)
}

impl From<StepError> for Failure {
    fn from(error: StepError) -> Self {
        match error {
            StepError::Job(error) => error.into(),
            StepError::Refused(refusal) => Failure::OtherRefused(refusal),
            StepError::WaitInterrupted(wait) => wait.into(),
        }
    }
}

impl Invocation<'_> {
    /// The log of the open run.
    pub(super) fn run_log(&self) -> RunLog<'static> {
        let run = self.open_run.as_ref();
        run.expect("`step` and `run` open their run first").log()
    }

    /// `cmd_step`
    pub(super) fn step(&mut self, pinned: &Pinned) -> Result<u8> {
        let (target, routes) = self.begin("step", pinned, &Value::None)?;
        self.log_step(&Num::from(1))?;
        let done = self.single_step(pinned, &target, &routes);
        worker::reap_adopted_children();
        done
    }

    fn single_step(
        &mut self,
        pinned: &Pinned,
        target: &ManagedRepository,
        routes: &RoutingOptions,
    ) -> Result<u8> {
        let (status, outcome) = self.run_one_step(pinned, target, routes, None)?;
        match &outcome {
            // It never waits.
            Outcome::Held(hold) => {
                self.usage_paused(pinned.runtime_root, target, hold, None)?;
                io::error_line(&usage_hold_message(hold, None)?);
            }
            Outcome::Record(record) if has_status(record, STATUS_INTERRUPTED) => {
                io::error_line(&interrupted_job_line(record)?);
            }
            _ => {}
        }
        Ok(status)
    }

    /// `cmd_run`
    pub(super) fn run(&mut self, pinned: &Pinned) -> Result<u8> {
        let pause_file = self.args.text("pause_file").filter(|file| !file.is_empty());
        let has_hooks = std::env::var_os(TEST_HOOKS_ENV).is_some_and(|value| value == "1");
        if pause_file.is_some() && !has_hooks {
            io::error_line(&format!(
                "--pause-file is test-support surface, inert unless {TEST_HOOKS_ENV}=1 is also set"
            ));
        }
        let max_steps = self.effective().get("run.max_steps");
        let max_steps = max_steps.cloned().unwrap_or(Value::None);
        let (target, routes) = self.begin("run", pinned, &max_steps)?;
        let done = self.run_steps(pinned, &target, &routes, &max_steps, has_hooks);
        worker::reap_adopted_children();
        done
    }

    /// What both commands do before their first step: the routes, the checks of the target, the
    /// record of the run, and the display of it.
    fn begin(
        &mut self,
        command: &str,
        pinned: &Pinned,
        max_steps: &Value,
    ) -> Result<(ManagedRepository, RoutingOptions)> {
        let root = pinned.runtime_root;
        let routes = routing_options(self.args, self.effective(), root, true, self.interrupts)?;
        let target = self.inspect_target()?;
        let run_id = job::new_job_id(&SystemClock)?;
        let start = RunStart {
            command,
            target_repo: &path_text(&target.root),
            max_steps,
            identity: pinned.identity,
        };
        self.open_run = Some(RunRecord::open(root, run_id.clone(), &start, &SystemClock));
        self.start_follower(root, &run_id);
        Ok((target, routes))
    }

    fn log_step(&self, n: &Num) -> Result<()> {
        // Between two steps nothing is under way that a Ctrl-C could cut short.
        self.interrupts.check()?;
        let details = dict(vec![("n", n.clone().into())]);
        self.run_log().event("step_started", &details);
        Ok(())
    }

    /// `_await_pause_file`
    fn await_pause_file(&self) -> Result<()> {
        let Some(file) = self.args.path("pause_file") else {
            return Ok(());
        };
        while !file.as_os_str().is_empty() && py_exists(&file) {
            self.interrupts.sleep(PAUSE_POLL)?;
        }
        Ok(())
    }

    /// `_run_steps`
    fn run_steps(
        &mut self,
        pinned: &Pinned,
        target: &ManagedRepository,
        routes: &RoutingOptions,
        max_steps: &Value,
        has_hooks: bool,
    ) -> Result<u8> {
        let max_steps = Num::from_value(max_steps).unwrap_or(Num::from(0));
        let root = pinned.runtime_root;
        let mut steps_run = Num::from(0);
        let mut pause = UsagePause::default();
        let mut limited = 0;
        while steps_run.compare(&max_steps) == Some(Ordering::Less) {
            if has_hooks {
                self.await_pause_file()?;
            }
            let number = steps_run.add(&Num::from(1))?;
            self.log_step(&number)?;
            let (status, outcome) = self.run_one_step(pinned, target, routes, Some(&mut pause))?;
            let record = match outcome {
                // An attempt that was held is no step.
                Outcome::Held(hold) => {
                    if self.usage_wait(root, target, &hold, &mut pause)? {
                        continue;
                    }
                    return Ok(status);
                }
                Outcome::Record(record) => Some(record),
                Outcome::Handoff | Outcome::NoAction => None,
            };
            let interrupted = record
                .as_ref()
                .filter(|record| has_status(record, STATUS_INTERRUPTED));
            if let Some(record) = interrupted {
                let fact = record.get("usage_limit").unwrap_or(&Value::None);
                if job::usage_limit_valid(fact) {
                    // The step is repeated after the reset, and that is no step either.
                    worker::reap_adopted_children();
                    let hold = mid_job_hold(record, fact)?;
                    limited += 1;
                    if limited >= LIMIT_ATTEMPTS {
                        self.usage_paused(root, target, &hold, None)?;
                        io::error_line(&format!(
                            "{LIMIT_STOP_PREFIX} -- the last {LIMIT_ATTEMPTS} attempts all \
                             reached the limit, so the reset time the provider reports is not \
                             trusted; check the clock and the usage reading, then run again"
                        ));
                        return Ok(EXIT_USAGE_PAUSED);
                    }
                    if self.usage_wait(root, target, &hold, &mut pause)? {
                        continue;
                    }
                    return Ok(EXIT_USAGE_PAUSED);
                }
            }
            steps_run = number;
            pause.waited = 0.0;
            worker::reap_adopted_children();
            if record
                .as_ref()
                .is_some_and(|r| has_status(r, STATUS_FINISHED))
            {
                limited = 0;
                continue;
            }
            if let Some(record) = interrupted {
                io::error_line(&interrupted_job_line(record)?);
            }
            return Ok(status);
        }
        Ok(EXIT_MAX_STEPS)
    }

    /// `_run_one_step`: looks for a newer generation, then runs at most one job. `pause` is that of
    /// `run`, which also waits at a gate that clears by itself.
    fn run_one_step(
        &mut self,
        pinned: &Pinned,
        target: &ManagedRepository,
        routes: &RoutingOptions,
        pause: Option<&mut UsagePause>,
    ) -> Result<(u8, Outcome)> {
        let (identity, runtime_root) = (pinned.identity, pinned.runtime_root);
        let origin = identity.origin_source_root.as_deref();
        let origin = origin.unwrap_or(&identity.source_root);
        if let Some(pending) = handoff::detect(identity, origin)? {
            let (complete, open) = classify_jobs(runtime_root)?;
            let repo = self.args.text("repo").unwrap_or_default();
            let command = next_generation_command(runtime_root, repo);
            let now = SystemClock.utc_now_stamp();
            handoff::write_handoff_record(
                runtime_root,
                &pending,
                &complete,
                &open,
                &command,
                &now,
            )?;
            self.run_log().event("handoff_detected", &Value::None);
            return Ok((EXIT_HANDOFF_PENDING, Outcome::Handoff));
        }
        let decided = self.execute_step(pinned, target, routes, pause)?;
        Ok(match decided {
            Stepped::Held(hold) => (EXIT_USAGE_PAUSED, Outcome::Held(hold)),
            Stepped::NoAction(decision) => {
                let event = no_action_event(&decision);
                self.run_log().event("no_action", &event);
                (EXIT_OK, Outcome::NoAction)
            }
            Stepped::Record(record) => (status_exit_code(&record)?, Outcome::Record(record)),
        })
    }

    /// [`job::execute_step`] with the settings in force and the parts of this machine.
    fn execute_step(
        &mut self,
        pinned: &Pinned,
        target: &ManagedRepository,
        routes: &RoutingOptions,
        pause: Option<&mut UsagePause>,
    ) -> Result<Stepped> {
        let runtime_root = pinned.runtime_root;
        let log = self.run_log();
        let waits = pause.is_some();
        let own_reviewer = self.reviewer_options(&target.root, runtime_root)?;
        let review = self.review_mode_options(&target.root, runtime_root)?;
        // Not through `effective`, so that the open run can be changed beside it.
        let settings = self.settings.as_ref();
        let settings = settings.expect("the settings are resolved before the command starts");
        let mut gate = Gate::new(
            runtime_root,
            &target.root,
            settings,
            log.clone(),
            self.budget,
            pause,
        )?;
        let mut admit = gate.as_mut().map(|gate| {
            move |route: &ResolvedRoute, provider: &'static str| gate.admit(route, provider)
        });
        let caps = round_caps(settings);
        let functional = functional_options(settings)?;
        let block = settings_block(settings);
        let limit = |key| settings.get(key).and_then(Num::from_value);
        let drain = limit("worker.drain_detach_seconds");
        // A time that no float can hold is no limit.
        let timeout = limit("worker.timeout_seconds").and_then(|limit| limit.to_f64().ok());
        let permission_mode = self.args.text("permission_mode");
        let permission_mode = permission_mode.filter(|mode| !mode.is_empty());
        let on_wait = |code: &str, deadline: &str| {
            let details = vec![("gate", text(code)), ("deadline", text(deadline))];
            log.event("waiting", &dict(details));
        };
        let new_job_id = || job::new_job_id(&SystemClock);
        let (environment, tmp_roots) = (environ(), short_tmp_roots());
        let step = Step {
            plan: Planning {
                runtime_root,
                repo: target,
                work_item_id: self.args.text("work_item"),
                routes,
                caps: &caps,
                review: ReviewSettings {
                    mode: &review.mode,
                    mode_source: review.source,
                    reviewer: own_reviewer.as_ref().map(reviewer),
                    same_provider: Some(reviewer(&review.same_provider)),
                },
                is_functional: functional.automated,
                permission_mode: permission_mode.unwrap_or(DEFAULT_PERMISSION_MODE),
                claude_bin: self.args.text("claude_binary"),
                codex_bin: review::CODEX.default_binary,
                interrupts: self.interrupts,
            },
            identity: pinned.identity,
            clock: &SystemClock,
            now: job::usage_now,
            now_ns,
            new_job_id: &new_job_id,
            processes: &Processes::system(),
            timeout,
            drain_detach_seconds: drain.as_ref(),
            controller_settings: Some(&block),
            auto_merge: is_on(settings, "merge.auto"),
            wait_seconds: if waits {
                seconds(settings, "merge.wait_seconds").into()
            } else {
                0
            },
            poll_seconds: seconds(settings, "merge.poll_seconds").into(),
            on_wait: Some(&on_wait),
            tester: tester(&functional),
            host: StepHost {
                tester: TesterHost {
                    stand_ins: StandIns {
                        interpreter: Interpreter::own_program(pinned.program.path.as_os_str()),
                        prefixes: &[],
                    },
                    tmp_roots: &tmp_roots,
                    probe: None,
                    claude_system_dir: None,
                    codex_system_dir: Path::new(SYSTEM_LAYER_DIR),
                    codex_system_dirs: &SYSTEM_READ_DIRS,
                    real_home: None,
                    inherited_env: &environment,
                },
                compose: None,
                review_system_dir: None,
                forge: None,
                claims_git: None,
            },
        };
        let admit = admit.as_mut().map(|admit| admit as &mut UsageGate<'_>);
        Ok(job::execute_step(&step, admit, self.open_run.as_mut())?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_end_of_a_job_has_its_exit_code() {
        for (status, code) in [
            (STATUS_FINISHED, 0),
            (STATUS_GATE_BLOCKED, 10),
            (STATUS_DECLINED, 15),
            (STATUS_FAILED, 30),
            (STATUS_INCOMPLETE, 35),
            (STATUS_INTERRUPTED, 40),
            (STATUS_HANDOFF_PENDING, 50),
        ] {
            let record = dict(vec![("status", text(status))]);
            assert_eq!(status_exit_code(&record).ok(), Some(code), "{status}");
        }
        for record in [dict(vec![("status", text("COMPLETED"))]), dict(vec![])] {
            assert!(status_exit_code(&record).is_err());
        }
    }
}
