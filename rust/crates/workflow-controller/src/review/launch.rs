//! A review from the copy of the worktree to the end of its job.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::pyfmt::os::py_realpath;
use workflow_core::pyfmt::py_strip;
use workflow_platform::process::Interrupts;

use super::attempt::{Attempt, AttemptContext, AttemptError, Compose};
use super::binary::resolve_binary;
use super::compose::tail;
use super::copy::{build_copy, settle_job_dir};
use super::credentials::copy_back_credentials;
use super::harness::{ReviewHarness, CODEX};
use super::home::transient_home_file;
use super::outcome::{LaunchResult, Settlement, Streams};
use super::process::OnSpawn;
use super::prompt::{build_prompt, PromptFacts};
use super::retained::{retain_pending_verdict, retain_verdict};
use super::rollouts::scan_rollouts;
use super::snapshot::{compare_snapshots, snapshot_repository};
use super::verdict::{
    expected_headers, mismatch_note, verify_verdict, Fields, Stage, VerdictCheck,
};
use super::{JobLayout, Result, ReviewError, RunResult};
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::Environment;
use crate::runtime::{evidence, relative_to, remove_tree, Raised};
use crate::value::Value;

/// How many of the changed files a detail names.
const SHOWN_CHANGES: usize = 20;

/// Reads the identity of the Workflow's state.
pub type StateIdentity<'a> = &'a dyn Fn() -> Result<Option<String>>;

/// One review.
#[derive(Clone, Copy)]
pub struct ReviewPlan<'a> {
    pub harness: &'a ReviewHarness,
    /// A path, or a name on `PATH`.
    pub binary: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    /// For each run.
    pub timeout: Duration,
    /// The real repository.
    pub worktree: &'a Path,
    pub runtime_root: &'a Path,
    /// Also the ownership tag of the job's processes.
    pub job_id: &'a str,
    pub operator_home: &'a Path,
    pub stage: &'a Stage,
    /// What the bundle's manifest says.
    pub manifest: &'a [(String, String)],
    pub prompt: PromptFacts<'a>,
    /// This folder, and the state's identity, must not change during the review either.
    pub feedback_dir: Option<&'a Path>,
    pub state_identity: Option<StateIdentity<'a>>,
    /// In place of Codex's own command.
    pub compose: Option<Compose<'a>>,
    /// In place of the harness's own folder.
    pub system_dir: Option<&'a Path>,
    /// Our own environment.
    pub inherited_env: &'a Environment,
    pub interrupts: &'a Interrupts,
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// The runtime root as a path in the repository, which a snapshot leaves out; nothing when it is
/// outside.
pub(crate) fn own_folder(runtime_root: &Path, repository: &Path) -> Result<Vec<PathBuf>> {
    let below = relative_to(&py_realpath(runtime_root)?, &py_realpath(repository)?);
    Ok(below.into_iter().collect())
}

/// The refusal to launch in `error`, if it is one.
fn refusal(error: &ReviewError) -> Option<&ControllerError> {
    match error {
        ReviewError::Raised(Raised::Refusal(refusal))
            if refusal.kind == ErrorKind::ReviewLaunchRefusedError =>
        {
            Some(refusal)
        }
        _ => None,
    }
}

/// The text of a run that failed: what the harness says, else all of the output.
pub(super) fn failure_text(made: &Attempt) -> String {
    let said = made.failure.clone().filter(|text| !text.is_empty());
    said.unwrap_or_else(|| {
        let text = |bytes| String::from_utf8_lossy(bytes).into_owned();
        text(&made.run.stdout) + &text(&made.run.stderr)
    })
}

/// Whether this is the retry for the header and has another status than the first verdict, which had
/// one.
pub fn retry_changed_status(obtained: &[Value], attempt: usize, status: Option<&str>) -> bool {
    let first = obtained.first().and_then(|first| first.get("status"));
    attempt == 2 && matches!(first, Some(Value::Str(first)) if Some(first.as_str()) != status)
}

fn shown_check(check: &VerdictCheck) -> Value {
    let mismatches = check.mismatches.iter().map(|mismatch| {
        let found = mismatch.found.iter().map(string).collect();
        Value::Dict(evidence(vec![
            ("label", string(&mismatch.label)),
            ("expected", string(&mismatch.expected)),
            ("found", Value::List(found)),
        ]))
    });
    Value::Dict(evidence(vec![
        ("status", status_value(check)),
        ("mismatches", Value::List(mismatches.collect())),
    ]))
}

fn status_value(check: &VerdictCheck) -> Value {
    check.status.as_ref().map_or(Value::None, string)
}

/// Runs a review and puts into `out`, which is empty before:
///
/// - `outcome`: `verdict`; `mismatch`, when the header is wrong twice; `changed`, when the repository or
///   the state changed, which voids the verdict; `status_changed`, when the retry for the header has
///   another status; `empty`; `limit`, as the harness's own record says; `timeout`; `failed`;
/// - `verdict` with its `status` for the first of them only, `check` for the last header, `detail`;
/// - `verdicts`: every verdict that was obtained, with its digest, its file and what became of it;
/// - `credentials`, the usage `readings` and `first_readings`, `subagents`, and as far as the harness
///   reports them `telemetry` and the facts whose names start with `usage_`; `home_retry`.
///
/// Every check is made again before each of the two runs. `on_spawn` is called for the first. The
/// credentials go back and the job's files are removed in every case.
pub fn launch_review(
    plan: &ReviewPlan,
    on_spawn: Option<OnSpawn>,
    out: &mut LaunchResult,
) -> Result<()> {
    let binary = resolve_binary(plan.binary)?;
    let family = plan.harness.verdict_family;
    let expected = expected_headers(plan.manifest, plan.stage, plan.model, family)?;
    let own = own_folder(plan.runtime_root, plan.worktree)?;
    let snapshot = || {
        let identity = plan
            .state_identity
            .map(|read| read())
            .transpose()?
            .flatten();
        let (root, feedback) = (plan.worktree, plan.feedback_dir);
        snapshot_repository(root, feedback, identity.as_deref(), &own, plan.interrupts)
    };
    let before = snapshot()?;
    let nothing = || Value::List(Vec::new());
    out.set_all([
        ("status", Value::None),
        ("verdict", Value::None),
        ("check", Value::None),
        ("outcome", string("failed")),
        ("credentials", Value::None),
        ("detail", Value::None),
        ("readings", nothing()),
        ("first_readings", nothing()),
        ("verdicts", nothing()),
        ("subagents", nothing()),
    ]);
    let mut job = Job {
        plan,
        layout: JobLayout::new(plan.runtime_root, plan.job_id),
        captured: None,
        streams: Streams::default(),
    };
    let settlement = Settlement::after(|| {
        job.run(&binary, &expected, on_spawn, out)?;
        if let Some(Value::Dict(retry)) = out.get("home_retry") {
            let entry = retry.first().map_or(&Value::None, |(_, entry)| entry);
            let mut detail = format!(
                "the first attempt was refused for the transient Codex-home file {}; it was removed \
                 and the attempt run again",
                entry.py_repr()?
            );
            if let Some(Value::Str(known)) = out.get("detail").filter(|known| known.truthy()) {
                detail = format!("{detail}; {known}");
            }
            out.set("detail", string(detail));
        }
        let mut changes = compare_snapshots(&before, &snapshot()?);
        if !changes.is_empty() {
            let is_returned =
                |_, entry: &Value| entry.get("disposition") == Some(&string("returned"));
            let void = string("void: the repository or the state identity changed");
            out.change_verdicts(is_returned, "disposition", void);
            changes.truncate(SHOWN_CHANGES);
            let detail = format!("changed during the review: {}", changes.join(", "));
            out.set_all([
                ("outcome", string("changed")),
                ("verdict", Value::None),
                ("detail", string(detail)),
            ]);
        }
        Ok(())
    });
    job.settle(settlement, out)
}

struct Job<'a> {
    plan: &'a ReviewPlan<'a>,
    layout: JobLayout,
    /// The digest of the credentials, once the private home has them.
    captured: Option<String>,
    streams: Streams,
}

impl Job<'_> {
    /// The copy, the private home, and at most two runs.
    fn run(
        &mut self,
        binary: &Path,
        expected: &Fields,
        mut on_spawn: Option<OnSpawn>,
        out: &mut LaunchResult,
    ) -> Result<()> {
        let plan = self.plan;
        let job_id = OsStr::new(plan.job_id);
        let strip = plan.harness.strip_paths;
        build_copy(
            plan.worktree,
            plan.runtime_root,
            job_id,
            strip,
            plan.interrupts,
        )?;
        self.captured = Some((plan.harness.build_home)(&self.layout, plan.operator_home)?);
        let environment = plan.harness.environment;
        let env = environment(&self.layout, binary, plan.job_id, plan.inherited_env);
        let layout = self.layout.clone();
        let ctx = AttemptContext {
            layout: &layout,
            binary,
            env: &env,
            model: plan.model,
            effort: plan.effort,
            timeout: plan.timeout,
            system_dir: plan
                .system_dir
                .unwrap_or(Path::new(plan.harness.system_dir)),
            compose: plan.compose,
            interrupts: plan.interrupts,
        };
        let mut note = None;
        let mut may_clear_home = plan.harness.name == CODEX.name;
        for attempt in [1, 2] {
            let prompt = build_prompt(plan.stage, expected, &plan.prompt, note.as_deref());
            let mut on_spawn = on_spawn.as_mut().filter(|_| attempt == 1);
            let mut invoke = || {
                let on_spawn = on_spawn.as_mut().map(|call| &mut ***call as OnSpawn);
                (plan.harness.attempt)(&ctx, &prompt, on_spawn)
            };
            let mut made = invoke();
            if let Err(AttemptError { error, .. }) = &made {
                let first = refusal(error).filter(|_| may_clear_home);
                let file = first.and_then(|first| transient_home_file(&first.evidence, &layout));
                if let (Some(first), Some(file)) = (first, file) {
                    may_clear_home = false;
                    self.clear_home(first, &file, out)?;
                    made = invoke();
                }
            }
            let made = match made {
                Ok(made) => made,
                Err(AttemptError { error, paid }) => {
                    if let Some(paid) = paid {
                        out.add_paid(paid.figures.as_ref(), &paid.reasoning)?;
                    }
                    return Err(error);
                }
            };
            match self.judge(attempt, made, expected, out)? {
                None => break,
                again => note = again,
            }
        }
        Ok(())
    }

    /// Removes the one file for which the private home was refused. The credentials and the sessions
    /// stay.
    fn clear_home(
        &self,
        refusal: &ControllerError,
        file: &Path,
        out: &mut LaunchResult,
    ) -> Result<()> {
        let home = self.layout.rel(&[CODEX.credentials.home_name]);
        let name = file.file_name().unwrap_or_default();
        remove_tree(self.plan.runtime_root, home.join(name), &[])?;
        let mut facts = refusal.evidence.iter();
        let entry = facts.find(|(name, _)| name == "entry");
        let entry = entry.map_or(Value::None, |(_, entry)| entry.clone());
        let retry = evidence(vec![
            ("entry", entry),
            ("message", string(&refusal.message)),
            ("evidence", Value::Dict(refusal.evidence.clone())),
        ]);
        out.set("home_retry", Value::Dict(retry));
        Ok(())
    }

    /// Records what a run left, then its outcome. A note asks for another run with it.
    fn judge(
        &mut self,
        attempt: usize,
        made: Attempt,
        expected: &Fields,
        out: &mut LaunchResult,
    ) -> Result<Option<String>> {
        let plan = self.plan;
        out.set("subagents", Value::List(made.subagents.clone()));
        out.add_paid(made.figures.as_ref(), &made.reasoning)?;
        let (last, first) = (made.readings.clone(), made.first_readings.clone());
        self.streams.add(last, first);
        // Kept before anything else can fail.
        let verdict = Some(&made.verdict).filter(|text| !py_strip(text).is_empty());
        if let Some(text) = verdict {
            let (root, job_id) = (plan.runtime_root, plan.job_id);
            out.add_verdict(retain_verdict(
                root, job_id, attempt, text, None, "pending",
            )?);
        }
        let place = out.verdicts().len().wrapping_sub(1);
        let end = |out: &mut LaunchResult, text: &str| {
            if verdict.is_some() {
                out.change_verdicts(|at, _| at == place, "disposition", string(text));
            }
        };
        let check = verdict.map(|text| verify_verdict(text, expected));
        if let Some(check) = &check {
            out.change_verdicts(|at, _| at == place, "status", status_value(check));
        }
        let RunResult {
            exit_code,
            timed_out,
            ..
        } = made.run;
        if timed_out {
            end(out, "not-ingested: timeout");
            out.set_all([
                ("outcome", string("timeout")),
                ("detail", string("the review passed its deadline")),
            ]);
            return Ok(None);
        }
        let check = match check {
            Some(check) if exit_code == Some(0) => check,
            _ => {
                let code = exit_code.map_or("None".to_owned(), |code| code.to_string());
                end(out, &format!("not-ingested: exit {code}"));
                let (outcome, detail) = if made.limit_error {
                    let limit = made.limit_detail.as_deref().unwrap_or("None");
                    let display = plan.harness.display;
                    ("limit", format!("{display} reported a limit ({limit})"))
                } else {
                    let is_empty = exit_code == Some(0);
                    let outcome = if is_empty { "empty" } else { "failed" };
                    (outcome, tail(&failure_text(&made)).to_owned())
                };
                out.set_all([("outcome", string(outcome)), ("detail", string(detail))]);
                return Ok(None);
            }
        };
        out.set_all([
            ("check", shown_check(&check)),
            ("status", status_value(&check)),
        ]);
        if !check.ok() {
            end(
                out,
                if attempt == 1 {
                    "not-ingested: header mismatch, retried once"
                } else {
                    "not-ingested: header mismatch"
                },
            );
            let note = mismatch_note(&check);
            out.set_all([("outcome", string("mismatch")), ("detail", string(&note))]);
            remove_tree(plan.runtime_root, self.layout.rel(&["verdict.md"]), &[])?;
            return Ok(Some(note));
        }
        let earlier = &out.verdicts()[..place];
        if retry_changed_status(earlier, attempt, check.status.as_deref()) {
            let status = |status: Option<&Value>| status.unwrap_or(&Value::None).py_str();
            let detail = format!(
                "the two attempts disagreed: the first verdict said {}, the retry {}; both verdicts \
                 are in the record",
                status(earlier.first().and_then(|first| first.get("status")))?,
                status(Some(&status_value(&check)))?,
            );
            end(out, "not-ingested: status changed on the header retry");
            out.set_all([
                ("outcome", string("status_changed")),
                ("detail", string(detail)),
            ]);
            return Ok(None);
        }
        end(out, "returned");
        out.set_all([
            ("outcome", string("verdict")),
            ("verdict", string(made.verdict)),
            ("detail", Value::None),
        ]);
        Ok(None)
    }

    /// The end of every review. No step looks for a Ctrl-C, so that none is left out.
    fn settle(self, mut settlement: Settlement<ReviewError>, out: &mut LaunchResult) -> Result<()> {
        let plan = self.plan;
        let harness = plan.harness;
        let home = self.layout.base().join(harness.credentials.home_name);
        settlement.step(|| retain_pending_verdict(out, plan.runtime_root, plan.job_id));
        if let Some(digest) = &self.captured {
            settlement.step(|| {
                let place = &harness.credentials;
                let done = copy_back_credentials(&self.layout, plan.operator_home, digest, place)?;
                out.set("credentials", string(done.as_str()));
                Ok(())
            });
        }
        settlement.step(|| {
            let readings = (harness.end_readings)(&home)?;
            let is_empty = readings.is_empty();
            let own = || Value::List(readings);
            out.set(
                "readings",
                if is_empty { self.streams.last() } else { own() },
            );
            Ok(())
        });
        if harness.keeps_sessions {
            settlement.step(|| {
                let scan = scan_rollouts(&home)?;
                out.set("subagents", Value::List(scan.subagents));
                out.set("usage_rollouts", Value::List(scan.rollouts));
                Ok(())
            });
        }
        out.set("first_readings", self.streams.first());
        settlement.step(|| {
            let job_id = OsStr::new(plan.job_id);
            settle_job_dir(plan.runtime_root, job_id, harness.keeps_sessions)
        });
        settlement.finish()
    }
}
