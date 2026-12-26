//! The job of an external review: a reviewer runs on a copy of the target, and its verdict goes to
//! the Workflow, which alone decides what it is worth.
//!
//! `own_job` says when the record is written.
//!
//! A Ctrl-C before the second write, or while the Workflow is given the verdict, writes no end: then
//! `resume` looks after the job.

use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::pyfmt::os::{path_text, py_is_file, py_join, py_parent, read_text};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::process::Interrupts;

use super::own_job::{
    fact, items, merged, of_review, own_action, planned_record, to_review, Ending, Gate, NewJobId,
    OwnJob, Planned, UsageGate,
};
use super::record::{now, optional, set};
use super::{
    admitted_digests, dict, obtained, python_error, string, with_disposition, JobError, PreState,
    Result, RunRecord, UsageHold, UsageTicker, Writer, REVIEW_DISTINCT_MODEL_CODE, REVIEW_KIND,
    STATUS_FAILED, STATUS_FINISHED, STATUS_INCOMPLETE,
};
use crate::decision::Decision;
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::Environment;
use crate::harness as adapters;
use crate::protocol;
use crate::protocol_decision::{self, Repo};
use crate::pynum::Num;
use crate::review::{
    self, Compose, Fields, LaunchResult, PromptFacts, ReviewError, ReviewHarness, ReviewPlan,
};
use crate::review_mode::{self, Signal, Stage};
use crate::review_rounds::split_rounds;
use crate::route_select::Admission;
use crate::routing::ResolvedRoute;
use crate::runtime::{self, Raised};
use crate::usage;
use crate::value::Value;
use crate::version::read_text_exception;

/// The role of an external review in the usage budget and in its record.
pub const REVIEW_ROLE: &str = "external-review";

// The codes in the evidence of a review that ended without a recorded verdict.
pub const REVIEW_HEADER_MISMATCH_CODE: &str = "ReviewHeaderMismatch";
pub const REVIEW_STATUS_CHANGED_CODE: &str = "ReviewStatusChangedOnRetry";
pub const REVIEW_CHANGED_CODE: &str = "ReviewRepositoryChanged";
pub const REVIEW_LIMIT_CODE: &str = "ReviewLimit";
pub const REVIEW_TIMEOUT_CODE: &str = "ReviewTimeout";
pub const REVIEW_EMPTY_CODE: &str = "ReviewEmpty";
pub const REVIEW_FAILED_CODE: &str = "ReviewFailed";
pub const REVIEW_INTERRUPTED_CODE: &str = "ReviewInterrupted";
pub const REVIEW_REFUSED_CODE: &str = "ReviewLaunchRefused";
pub const REVIEW_STATE_CHANGED_CODE: &str = "ReviewStateIdentityChanged";

/// The Workflow's exception for an approval by a model that is not distinct from the author's.
const DISTINCT_MODEL_EXCEPTION: &str = "DistinctReviewerModelsRequiredError";

/// The reviewer, as the settings name it.
#[derive(Clone, Copy, Debug)]
pub struct Reviewer<'a> {
    pub harness: &'a str,
    pub model: &'a str,
    pub effort: &'a str,
    pub timeout_seconds: u32,
    /// The operator's own home of the harness, which holds the credentials.
    pub operator_home: &'a Path,
    pub binary: &'a str,
    pub brief: Option<&'a str>,
}

/// The review of one external gate.
#[derive(Clone, Copy)]
pub struct ReviewStep<'a> {
    pub writer: Writer<'a>,
    pub work_item_id: &'a str,
    /// The gate, with the Workflow's answer.
    pub decision: &'a Decision,
    pub pre_state: &'a PreState,
    pub reviewer: Reviewer<'a>,
    pub stage: Stage,
    /// The kind of the verdict.
    pub kind: &'static str,
    /// The setting `review.mode`, and where it came from.
    pub mode: &'a str,
    pub mode_source: &'a str,
    /// The policy signal under which the reviewer may be of the author's provider; only a review that
    /// needs it has it.
    pub lowered: Option<&'a Signal>,
    /// What the step did to the branch before.
    pub preflight_events: &'a [String],
    pub controller_settings: Option<&'a Value>,
    /// The file of the lifecycle lock, which this process holds and the reviewer never gets.
    pub lifecycle_lock: &'a Path,
    /// Where the routing came from.
    pub config_source: &'a str,
    pub new_job_id: &'a NewJobId<'a>,
    /// The time of the usage budget, see [`usage_now`](super::usage_now).
    pub now: fn() -> f64,
    /// See [`ReviewPlan`].
    pub compose: Option<Compose<'a>>,
    pub system_dir: Option<&'a Path>,
    pub inherited_env: &'a Environment,
    pub interrupts: &'a Interrupts,
}

/// How a review step ended.
#[derive(Debug)]
pub enum Reviewed {
    /// The job's last record.
    Record(Value),
    /// The budget admits no review now: there is no job.
    Held(UsageHold),
}

/// The bundle under review, as the Workflow names it.
struct Bundle {
    path: String,
    manifest: Fields,
    feedback_dir: Option<PathBuf>,
    changes_path: Option<String>,
}

/// Runs the review of an external gate and hands its verdict to the Workflow, instead of recording the
/// gate as blocked. An error before the budget is asked leaves nothing behind.
pub fn run_review_job(
    step: &ReviewStep<'_>,
    usage_gate: Option<&mut UsageGate<'_>>,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Reviewed> {
    let reviewer = &step.reviewer;
    let harness = review::harness(reviewer.harness).map_err(of_review)?;
    let info = step.decision.protocol.as_ref().ok_or_else(|| {
        let message = "'NoneType' object has no attribute 'document'";
        python_error("AttributeError", message)
    })?;
    let runtime_root = step.writer.runtime_root;
    // What it cannot remove now stays for the next review.
    let _ = review::sweep_retained(runtime_root, (step.now)());
    let bundle = read_bundle(step, harness)?;
    let snapshot = info.document.get("snapshot").unwrap_or(&Value::None);
    let external_round = split_rounds(snapshot, step.stage.name())
        .map(|rounds| rounds.external.add(&Num::from(1)))
        .transpose()
        .map_err(JobError::Raised)?;

    let route = route(step, harness)?;
    let provider = match harness.verdict_family == review_mode::CLAUDE_FAMILY {
        true => usage::PROVIDER_CLAUDE,
        false => usage::PROVIDER_CODEX,
    };
    let token = match usage_gate {
        None => None,
        Some(admit) => match admit(&route, provider)? {
            Admission::Token(token) => token,
            Admission::Hold(mut hold) => {
                hold.preflight_events = step.preflight_events.to_vec();
                return Ok(Reviewed::Held(hold));
            }
        },
    };

    let job_id = &(step.new_job_id)().map_err(JobError::Raised)?;
    let record = first_record(
        step,
        harness,
        &route,
        &bundle,
        external_round.clone(),
        job_id,
    );
    let mut job = Job {
        step,
        harness,
        own: OwnJob {
            writer: step.writer,
            now: step.now,
            job_id,
            block: "review",
            record,
        },
    };
    let (token_text, settings) = (token.as_deref(), step.controller_settings);
    let command = command(step.stage);
    job.own
        .plan(token_text, settings, &command, run.as_deref_mut())?;
    let nothing = &LaunchResult::default();
    match job
        .own
        .check_gate(step.decision, "review", step.interrupts)?
    {
        Gate::Current => {}
        Gate::Stale(ending) => return job.finish(nothing, ending, run).map(Reviewed::Record),
        Gate::Unknown(ending, error) => {
            job.finish(nothing, ending, run)?;
            return Err(error);
        }
    }
    job.own.write_launched()?;
    job.review(token, &bundle, external_round, run)
        .map(Reviewed::Record)
}

fn command(stage: Stage) -> String {
    format!("review.{}.external", stage.name())
}

fn protocol_options<'a>(
    step: &ReviewStep<'a>,
    digests: Option<&'a protocol::Digests>,
) -> protocol::Options<'a> {
    protocol::Options {
        expected_digests: digests,
        ..protocol::Options::new(step.interrupts)
    }
}

/// Finds the bundle through the Workflow's own answers. A bundle without a manifest, or whose manifest
/// lacks a value that the verdict must name, refuses.
fn read_bundle(step: &ReviewStep<'_>, harness: &ReviewHarness) -> Result<Bundle> {
    let root = step.writer.repo.root.as_path();
    let digests = admitted_digests(&Repo::from(step.writer.repo));
    let resolve = |kind| {
        let options = protocol_options(step, digests.as_ref());
        protocol::resolve_artifact(root, step.work_item_id, kind, options)
    };
    let bundle = resolve("review_bundle")?.path;
    let feedback = resolve("review_feedback")?.path;
    let is_there = |path: &String| !path.is_empty();
    let manifest_of = |path: &String| {
        let folder = py_join(root, Path::new(path));
        py_join(&folder, Path::new("MANIFEST.md"))
    };
    let found = bundle.as_ref().filter(|path| is_there(path));
    let found = found
        .map(|path| (path, manifest_of(path)))
        .filter(|(_, manifest)| py_is_file(manifest));
    let Some((path, manifest)) = found else {
        let shown = bundle.as_deref().map_or("None".to_owned(), py_repr_str);
        let message = format!(
            "the review bundle of {} has no MANIFEST.md at {shown}; nothing was started",
            step.work_item_id
        );
        let evidence = vec![
            ("check", string("manifest")),
            ("entry", optional(bundle.as_deref())),
        ];
        return Err(of_review(review::refuse(message, evidence)));
    };
    let text = read_text(&manifest)
        .map_err(|fail| JobError::Raised(read_text_exception(&manifest, fail)))?;
    let manifest = review::parse_manifest(&text);
    let stage = review::stage(step.stage.name()).map_err(JobError::Raised)?;
    let (model, family) = (step.reviewer.model, harness.verdict_family);
    review::expected_headers(&manifest, stage, model, family).map_err(of_review)?;
    let feedback = feedback.filter(is_there);
    Ok(Bundle {
        feedback_dir: feedback.map(|path| py_parent(&py_join(root, Path::new(&path)))),
        changes_path: review::changes_file_for(root, path, &manifest, stage.reviewer_role),
        path: path.clone(),
        manifest,
    })
}

fn route(step: &ReviewStep<'_>, harness: &ReviewHarness) -> Result<ResolvedRoute> {
    let is_same_provider = harness.name == review_mode::SAME_PROVIDER_HARNESS;
    let (prefix, harness_source) = match is_same_provider {
        true => ("reviewer.same_provider_", "review.mode"),
        false => ("reviewer.", "reviewer.harness"),
    };
    Ok(ResolvedRoute {
        role: REVIEW_ROLE.to_owned(),
        model: Some(step.reviewer.model.to_owned()),
        effort: Some(step.reviewer.effort.to_owned()),
        single_agent: true,
        model_source: format!("{prefix}model"),
        effort_source: format!("{prefix}effort"),
        harness: adapters::get(harness.name)?.name.to_owned(),
        harness_source: harness_source.to_owned(),
    })
}

/// The first record of the job. It holds all that a later Controller needs to end the review.
fn first_record(
    step: &ReviewStep<'_>,
    harness: &ReviewHarness,
    route: &ResolvedRoute,
    bundle: &Bundle,
    external_round: Option<Num>,
    job_id: &str,
) -> Value {
    let (writer, reviewer, decision) = (&step.writer, &step.reviewer, step.decision);
    let created_at = now(writer.clock);
    let credentials = py_join(reviewer.operator_home, Path::new(harness.credentials.file));
    let info = decision.protocol.as_ref();
    let mut review = dict(vec![
        ("stage", string(step.stage.name())),
        ("kind", string(step.kind)),
        (
            "action_id",
            optional(info.and_then(|info| info.action_id.as_deref())),
        ),
        ("row", optional(info.map(|info| info.row.as_str()))),
        (
            "state_identity",
            optional(info.and_then(|info| info.state_identity.as_deref())),
        ),
        ("harness", string(harness.name)),
        ("launched", Value::Bool(false)),
        (
            "timeout_seconds",
            Value::int(reviewer.timeout_seconds.into()),
        ),
        ("operator_home", string(path_text(reviewer.operator_home))),
        (
            "captured_digest",
            review::sha256_file(&credentials).map_or(Value::None, Value::Str),
        ),
        ("bundle", string(&bundle.path)),
        ("mode", string(step.mode)),
        ("mode_source", string(step.mode_source)),
    ]);
    if let Some(round) = external_round {
        set(&mut review, "external_round", Value::from(round));
    }
    if let Some(signal) = step.lowered {
        let (status, lowered, label, other) = signal.key(step.stage);
        let flags = [lowered, label, other].map(Value::Bool);
        let key = std::iter::once(string(status)).chain(flags).collect();
        set(&mut review, "lowered", Value::Bool(true));
        set(&mut review, "signal_key", Value::List(key));
    }
    let mut worker_route = route.to_record();
    set(
        &mut worker_route,
        "config_source",
        string(step.config_source),
    );
    let planned = Planned {
        kind: REVIEW_KIND,
        work_item_id: step.work_item_id,
        decision,
        pre_state: step.pre_state,
        selected_action: own_action("external_review", &command(step.stage), decision),
        lifecycle_lock: step.lifecycle_lock,
        worker_route,
        blocks: vec![("review", review)],
    };
    planned_record(writer, job_id, planned, created_at)
}

struct Job<'a> {
    step: &'a ReviewStep<'a>,
    harness: &'static ReviewHarness,
    own: OwnJob<'a>,
}

impl Job<'_> {
    /// The start of the reviewer up to the end of the job.
    fn review(
        &mut self,
        token: Option<String>,
        bundle: &Bundle,
        external_round: Option<Num>,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let step = self.step;
        let (writer, reviewer) = (&step.writer, &step.reviewer);
        let root = writer.repo.root.as_path();
        let ticker = self.own.ticker(token)?;
        let digests = admitted_digests(&Repo::from(writer.repo));
        let identity_now = || {
            let options = protocol_options(step, digests.as_ref());
            let answer = protocol::next_action(root, Some(step.work_item_id), None, options);
            let answer = answer.map_err(to_review)?;
            Ok(answer.basis.map(|basis| basis.state_identity))
        };
        let round = external_round.and_then(|round| match round {
            Num::Int(digits) => digits.parse().ok(),
            Num::Float(_) => None,
        });
        let plan = ReviewPlan {
            harness: self.harness,
            binary: reviewer.binary,
            model: reviewer.model,
            effort: reviewer.effort,
            timeout: Duration::from_secs(reviewer.timeout_seconds.into()),
            worktree: root,
            runtime_root: writer.runtime_root,
            job_id: self.own.job_id,
            operator_home: reviewer.operator_home,
            stage: review::stage(step.stage.name()).map_err(JobError::Raised)?,
            manifest: &bundle.manifest,
            prompt: PromptFacts {
                bundle_dir: &bundle.path,
                brief: reviewer.brief,
                changes_path: bundle.changes_path.as_deref(),
                round,
            },
            feedback_dir: bundle.feedback_dir.as_deref(),
            state_identity: Some(&identity_now),
            compose: step.compose,
            system_dir: step.system_dir,
            inherited_env: step.inherited_env,
            interrupts: step.interrupts,
        };
        let mut out = LaunchResult::default();
        let mut is_spawned = false;
        let mut on_spawn = |pid: i32, pgid: i32| {
            is_spawned = true;
            self.own.name_process(pid, pgid).map_err(to_review)?;
            ticker
                .as_ref()
                .map_or(Ok(()), UsageTicker::start)
                .map_err(to_review)
        };
        let launched = review::launch_review(&plan, Some(&mut on_spawn), &mut out);
        // The renewals go on until the end of a failed launch is written.
        match launched {
            Ok(()) => drop(ticker),
            Err(error) => return self.end_failed_launch(error, is_spawned, &out, run),
        }
        self.end_review(&out, digests.as_ref(), run)
    }

    /// The end after a launch that failed. Nothing of the reviewer runs any more. One that never
    /// started gives its reservation back; one that did has used allowance and is charged.
    fn end_failed_launch(
        &mut self,
        error: ReviewError,
        is_spawned: bool,
        out: &LaunchResult,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let not_started = ("not_started", Value::Bool(!is_spawned));
        let credentials = ("credentials", fact(out, "credentials"));
        let obtained = obtained(&facts(out));
        let refusal = match error {
            ReviewError::Interrupted => {
                let display = self.harness.display;
                let mut review = merged(
                    dict(vec![("outcome", string("interrupted")), credentials]),
                    obtained,
                );
                if !is_spawned {
                    set(&mut review, not_started.0, not_started.1);
                }
                let message = format!(
                    "the review was interrupted (Ctrl-C); the {display} process group was killed"
                );
                let evidence = vec![
                    ("code", string(REVIEW_INTERRUPTED_CODE)),
                    ("message", string(message)),
                ];
                self.finish(out, Ending::new(STATUS_INCOMPLETE, review, evidence), run)?;
                return Err(JobError::Interrupted);
            }
            ReviewError::Raised(Raised::Refusal(refusal))
                if refusal.kind == ErrorKind::ReviewLaunchRefusedError =>
            {
                refusal
            }
            ReviewError::Raised(error) => {
                let detail = error.to_string();
                let review = dict(vec![
                    not_started,
                    ("outcome", string("error")),
                    ("detail", string(&detail)),
                    credentials,
                ]);
                let evidence = vec![
                    ("code", string(error.class_name())),
                    ("message", string(detail)),
                ];
                let ending = Ending::new(STATUS_FAILED, merged(review, obtained), evidence);
                self.finish(out, ending, run)?;
                return Err(error.into());
            }
        };
        let review = dict(vec![
            not_started,
            ("outcome", string("refused")),
            ("detail", string(&refusal.message)),
            credentials,
        ]);
        let evidence = vec![
            ("code", string(REVIEW_REFUSED_CODE)),
            ("message", string(&refusal.message)),
            ("evidence", Value::Dict(refusal.evidence)),
        ];
        let ending = Ending::new(STATUS_FAILED, merged(review, obtained), evidence);
        self.finish(out, ending, run)
    }

    /// The end after a launch that says how the review went.
    fn end_review(
        &mut self,
        out: &LaunchResult,
        digests: Option<&protocol::Digests>,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let common = dict(vec![
            ("outcome", fact(out, "outcome")),
            ("credentials", fact(out, "credentials")),
            ("detail", fact(out, "detail")),
            ("verdict_status", fact(out, "status")),
        ]);
        let common = merged(common, obtained(&facts(out)));
        let outcome = match out.get("outcome") {
            Some(Value::Str(outcome)) => outcome.as_str(),
            _ => "failed",
        };
        let detail = |or: &str| match out.get("detail") {
            Some(Value::Str(detail)) if !detail.is_empty() => string(detail),
            _ => string(or),
        };
        let (status, code, or) = match (outcome, out.get("verdict")) {
            ("verdict", Some(Value::Str(verdict))) => {
                let ending = self.ingest(verdict, digests, common)?;
                return self.finish(out, ending, run);
            }
            ("mismatch", _) => {
                let check = out.get("check");
                let mismatches = items(check.and_then(|check| check.get("mismatches")));
                let mismatches = || Value::List(mismatches.to_vec());
                let mut review = common;
                set(&mut review, "mismatches", mismatches());
                let evidence = vec![
                    ("code", string(REVIEW_HEADER_MISMATCH_CODE)),
                    (
                        "message",
                        string(
                            "the verdict's header lines did not equal the bundle's values after the \
                             one bounded retry",
                        ),
                    ),
                    ("mismatches", mismatches()),
                ];
                return self.finish(out, Ending::new(STATUS_FAILED, review, evidence), run);
            }
            ("status_changed", _) => (
                STATUS_FAILED,
                REVIEW_STATUS_CHANGED_CODE,
                "the retry changed the status",
            ),
            ("changed", _) => (STATUS_INCOMPLETE, REVIEW_CHANGED_CODE, outcome),
            ("limit", _) => (STATUS_INCOMPLETE, REVIEW_LIMIT_CODE, outcome),
            ("timeout", _) => (STATUS_INCOMPLETE, REVIEW_TIMEOUT_CODE, outcome),
            ("empty", _) => (STATUS_INCOMPLETE, REVIEW_EMPTY_CODE, outcome),
            _ => (STATUS_FAILED, REVIEW_FAILED_CODE, "the review failed"),
        };
        let evidence = vec![("code", string(code)), ("message", detail(or))];
        self.finish(out, Ending::new(status, common, evidence), run)
    }

    /// Hands a verdict with the right header to the Workflow, when its state is still the one that the
    /// review began with. What the Workflow refuses leaves the gate open.
    fn ingest(
        &self,
        verdict: &str,
        digests: Option<&protocol::Digests>,
        common: Value,
    ) -> Result<Ending> {
        let step = self.step;
        let (root, runtime_root) = (step.writer.repo.root.as_path(), step.writer.runtime_root);
        let info = step.decision.protocol.as_ref();
        let refused = |error: &ControllerError, disposition: &str| {
            let evidence = vec![
                ("code", string(error.kind.class_name())),
                ("message", string(&error.message)),
                ("evidence", Value::Dict(error.evidence.clone())),
            ];
            let review = with_disposition(&common, disposition);
            Ok(Ending::new(STATUS_FAILED, review, evidence))
        };
        if let Some(identity) = info.and_then(|info| info.state_identity.as_deref()) {
            let options = protocol_options(step, digests);
            let item = Some(step.work_item_id);
            match protocol::next_action(root, item, Some(identity), options) {
                Ok(_) => {}
                Err(JobError::Refused(error)) if protocol_decision::is_stale(&error) => {
                    let void = "void: the Workflow state changed during the review";
                    let message =
                        "the Workflow state changed while the review ran; the verdict was \
                                   discarded and the next step re-decides";
                    let evidence = vec![
                        ("code", string(REVIEW_STATE_CHANGED_CODE)),
                        ("message", string(message)),
                    ];
                    let review = with_disposition(&common, void);
                    return Ok(Ending::new(STATUS_INCOMPLETE, review, evidence));
                }
                Err(JobError::Refused(error)) => {
                    return refused(&error, "not-ingested: the state identity check refused")
                }
                Err(error) => return Err(error),
            }
        }
        let job_id = self.own.job_id;
        let rel = format!("reviews/{job_id}-verdict.md");
        let recorded = (|| {
            let path = runtime::write_bytes(runtime_root, &rel, verdict.as_bytes())?;
            let run_ref = format!("{}:{job_id}", self.harness.name);
            let answer = protocol::record_external_result(
                root,
                step.work_item_id,
                step.kind,
                &path,
                Some(&run_ref),
                protocol_options(step, digests),
            );
            // The answer counts, whether the file goes or not.
            let _ = runtime::remove_file(runtime_root, &rel);
            answer
        })();
        let recorded = match recorded {
            Ok(recorded) => recorded,
            Err(JobError::Refused(error)) => {
                let disposition = format!("not-ingested: {}", error.kind.class_name());
                return refused(&error, &disposition);
            }
            Err(error) => return Err(error),
        };
        let Some(refusal) = &recorded.refusal else {
            let mut review = with_disposition(&common, "ingested");
            set(&mut review, "ingested", string("recorded"));
            set(&mut review, "round", recorded.round);
            set(
                &mut review,
                "bundle_id",
                optional(recorded.bundle_id.as_deref()),
            );
            let after = recorded.basis.as_ref().map(|basis| basis.phase.as_str());
            return Ok(Ending {
                status: STATUS_FINISHED,
                fields: review,
                evidence: None,
                recorded: Some(optional(after)),
                event: None,
            });
        };
        let native = |key| refusal.native.get(key);
        let is_distinct = step.lowered.is_some()
            && matches!(native("exception"), Some(Value::Str(name))
                if name == DISTINCT_MODEL_EXCEPTION);
        let (status, name, code, message) = if is_distinct {
            // The policy signal was out of date. The next step finds this end and starts no other
            // review while neither the state nor the signal has changed.
            let detail = match native("message").filter(|message| message.truthy()) {
                Some(message) => super::text(message)?,
                None => refusal.message.clone(),
            };
            let message = review_mode::distinct_refusal_message(step.mode, step.stage, &detail);
            let code = REVIEW_DISTINCT_MODEL_CODE;
            (STATUS_INCOMPLETE, DISTINCT_MODEL_EXCEPTION, code, message)
        } else {
            let code = refusal.code.as_str();
            (STATUS_FAILED, code, code, refusal.message.clone())
        };
        let disposition = format!("refused by the Workflow: {name}");
        let mut review = with_disposition(&common, &disposition);
        set(&mut review, "ingested", string(&recorded.outcome));
        let evidence = vec![
            ("code", string(code)),
            ("message", string(message)),
            ("outcome", string(&recorded.outcome)),
        ];
        Ok(Ending::new(status, review, evidence))
    }

    /// Ends the job with what the review gave and, when the reviewer was started, what it used.
    fn finish(
        &mut self,
        out: &LaunchResult,
        ending: Ending,
        run: Option<&mut RunRecord<'_>>,
    ) -> Result<Value> {
        let mut ended = self.own.ended(ending);
        ended.add_usage(self.harness, out, self.step.reviewer.model);
        let details = ["outcome", "detail", "subagents"];
        self.own.end(ended, out, details, run)
    }
}

fn facts(out: &LaunchResult) -> Value {
    Value::Dict(out.facts().to_vec())
}
