//! The command `explain`: what the next step would do, why, and what a person has to do at a gate.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;

use super::inspect::fields;
use super::options::{functional_options, is_on, round_caps, routing_options};
use super::pinned::Pinned;
use super::{Failure, Invocation, Result, EXIT_OK};
use crate::decision::{phase_to_wire, Decision, HumanGate, Phase, ProtocolInfo};
use crate::errors::ErrorKind;
use crate::identity::runtime_record;
use crate::job::{
    self, text_of, PendingJob, Processes, ReviewOptions, STATUS_COMPLETED, TERMINAL_STATUSES,
};
use crate::lock::probe_lifecycle_lock;
use crate::managed_repo::ManagedRepository;
use crate::milestone_branch::{predict, Context};
use crate::observe::{
    activity_fields, diagnosis_lines, job_activity, list_jobs, read_job, stream_diagnosis, Clock,
};
use crate::protocol_decision::{decide_after_preflight, Item, Repo};
use crate::routing::no_overrides;
use crate::runtime::evidence;
use crate::target_state::{self, WorkItemView};
use crate::telemetry::item;
use crate::value::{DumpOptions, Value};

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, text)
}

fn texts(values: &[String]) -> Value {
    Value::List(values.iter().map(text).collect())
}

fn dict(fields: Vec<(&str, Value)>) -> Value {
    Value::Dict(evidence(fields))
}

/// `str(block[key])[:12]`
fn short(block: &Value, key: &str) -> Result<String> {
    Ok(text_of(block, key)?.chars().take(12).collect())
}

/// `", ".join(block[key])`
fn joined(block: &Value, key: &str) -> Result<String> {
    let Value::List(entries) = item(block, key)? else {
        return Ok(String::new());
    };
    let shown: Result<Vec<_>, _> = entries.iter().map(Value::py_str).collect();
    Ok(shown?.join(", "))
}

fn is_true(block: &Value, key: &str) -> bool {
    block.get(key).is_some_and(Value::truthy)
}

/// `_pending_job_details`: what the job of a pending file is doing. Nothing for a record without a
/// `worker_state`.
fn pending_details(
    runtime_root: &Path,
    root: &Path,
    job_id: &str,
    processes: &Processes,
) -> Result<Vec<(String, Value)>> {
    let record = read_job(runtime_root, job_id);
    let is_ours = |record: &Value| record.get("target_repo") == Some(&text(path_text(root)));
    let Some(record) = record.filter(is_ours) else {
        return Ok(Vec::new());
    };
    let clock = Clock::system();
    let Some(activity) = job_activity(&record, runtime_root, None, processes, &clock)? else {
        return Ok(Vec::new());
    };
    let mut details = fields(activity_fields(&activity.to_dict())?);
    details.push(("activity_text".to_owned(), text(&activity.text)));
    if record.get("status") == Some(&text(STATUS_COMPLETED)) {
        let diagnosis = stream_diagnosis(&record)?;
        details.extend(diagnosis.map(|found| ("stream_diagnosis".to_owned(), found)));
    }
    Ok(details)
}

/// `_last_job_diagnosis`: the newest job of the target, when it has ended and its output has
/// something to explain.
fn last_job_diagnosis(runtime_root: &Path, root: &Path) -> Result<Option<Value>> {
    let target = text(path_text(root));
    let mut records = list_jobs(runtime_root)?;
    records.retain(|record| record.get("target_repo") == Some(&target));
    let Some(record) = records.pop() else {
        return Ok(None);
    };
    let status = record.get("status");
    if !matches!(status, Some(Value::Str(status)) if TERMINAL_STATUSES.contains(&status.as_str())) {
        return Ok(None);
    }
    let field = |key| record.get(key).cloned().unwrap_or(Value::None);
    Ok(stream_diagnosis(&record)?.map(|diagnosis| {
        dict(vec![
            ("job_id", field("job_id")),
            ("status", field("status")),
            ("stream_diagnosis", diagnosis),
        ])
    }))
}

fn protocol_block(info: &ProtocolInfo) -> Value {
    dict(vec![
        ("release", optional(info.release.as_deref())),
        (
            "protocol_version",
            optional(info.protocol_version.as_deref()),
        ),
        ("row", text(&info.row)),
        ("disposition", text(&info.disposition)),
        ("action_id", optional(info.action_id.as_deref())),
        ("state_identity", optional(info.state_identity.as_deref())),
        ("route", optional(info.route.as_deref())),
        ("alternatives", texts(&info.alternatives)),
    ])
}

fn gate_block(gate: &HumanGate) -> Value {
    dict(vec![
        ("repository", text(&gate.repository)),
        ("work_item_id", gate.work_item_id.clone()),
        ("phase", text(&gate.phase)),
        ("what_is_required", text(&gate.what_is_required)),
        ("artifact_path", optional(gate.artifact_path.as_deref())),
        ("safe_resume_command", text(&gate.safe_resume_command)),
    ])
}

/// What the next step does instead of stopping at a gate, or before it.
#[derive(Default)]
struct Forecasts {
    review_mode: Option<Value>,
    pr_report: Option<Value>,
    functional: Option<Value>,
}

impl Invocation<'_> {
    /// `cmd_explain`
    pub(super) fn explain(&mut self, pinned: &Pinned) -> Result<u8> {
        let runtime_root = pinned.runtime_root;
        let target = self.inspect_target()?;
        let root = target.root.as_path();
        let processes = Processes::system();
        let generation = pinned.identity.generation.as_ref();
        let pending = job::pending_jobs(runtime_root, root, generation, &processes)?;
        let lock = probe_lifecycle_lock(root)?;
        let details = pending
            .iter()
            .map(|job| pending_details(runtime_root, root, &job.job_id, &processes))
            .collect::<Result<Vec<_>>>()?;
        let last_job = last_job_diagnosis(runtime_root, root)?;
        let json = self.args.flag("json");
        if !json {
            self.print_pending_jobs(&pending, &details)?;
            self.print_last_job(last_job.as_ref())?;
            self.out.line(&format!("lifecycle lock: {lock}"));
        }

        let snapshot = target_state::read(root)?;
        let named = self.args.text("work_item");
        let work_item = target_state::select_work_item(&snapshot, named)?;
        let mut branch = Context::new(root, runtime_root);
        branch.auto_merge = is_on(self.effective(), "merge.auto");
        let preflight = predict(&branch, named)?;
        let (decision, forecasts) =
            self.next_decision(runtime_root, &target, work_item, preflight.as_ref())?;
        let refusal = if decision.automatic && decision.protocol.is_some() {
            let item = work_item.map(Item::from);
            job::last_refusal_report(runtime_root, &Repo::from(&target), item, &decision)?
        } else {
            String::new()
        };

        if !json {
            self.print_decision(&decision, &forecasts, preflight.as_ref(), &refusal)?;
            return Ok(EXIT_OK);
        }
        let action = decision.action.as_ref();
        let pending = pending.iter().zip(details).map(|(job, details)| {
            let mut entry = fields(job.to_dict());
            entry.extend(details);
            Value::Dict(entry)
        });
        let mut view = vec![
            (
                "observed_phase",
                text(phase_to_wire(&decision.observed_phase)),
            ),
            ("evidence", texts(&decision.evidence)),
            ("automatic", Value::Bool(decision.automatic)),
            ("declined", Value::Bool(decision.declined)),
            ("action", optional(action.map(|a| a.command.as_str()))),
            (
                "task_addendum",
                optional(action.and_then(|a| a.task_addendum.as_deref())),
            ),
            ("reason", text(&decision.reason)),
            (
                "gate",
                decision.gate.as_ref().map_or(Value::None, gate_block),
            ),
            ("pending_jobs", Value::List(pending.collect())),
        ];
        view.extend(last_job.map(|last| ("last_job", last)));
        view.push(("lifecycle_lock", text(lock)));
        view.push(("controller", runtime_record(pinned.identity)));
        view.extend(preflight.map(|found| ("repository_preflight", found)));
        view.extend(
            decision
                .protocol
                .as_ref()
                .map(|info| ("protocol", protocol_block(info))),
        );
        view.extend(forecasts.review_mode.map(|found| ("review_mode", found)));
        view.extend(forecasts.pr_report.map(|found| ("pr_report", found)));
        view.extend(forecasts.functional.map(|found| ("functional", found)));
        if !refusal.is_empty() {
            view.push(("last_worker_report", text(refusal)));
        }
        self.out.json(&dict(view), &DumpOptions::DEFAULT)?;
        Ok(EXIT_OK)
    }

    /// The decision of the Workflow with the bounds that a step puts on it, and what the step does
    /// at a gate. A target whose Workflow answers no such question is refused before this.
    fn next_decision(
        &mut self,
        runtime_root: &Path,
        target: &ManagedRepository,
        work_item: Option<&WorkItemView>,
        preflight: Option<&Value>,
    ) -> Result<(Decision, Forecasts)> {
        let repo = Repo::from(target);
        let item = || work_item.map(Item::from);
        let base = match preflight.and_then(|found| found.get("base")) {
            Some(Value::Str(base)) => Some(base.as_str()),
            _ => None,
        };
        let caps = round_caps(self.effective());
        let (mut decision, advisories) =
            decide_after_preflight(&repo, item(), base, self.interrupts)?;
        let mut forecasts = Forecasts::default();
        if decision.protocol.is_none() {
            return Ok((decision, forecasts));
        }
        if decision.automatic {
            let bounded =
                match job::no_progress_gate(runtime_root, &repo, item(), &decision, &advisories)? {
                    Some(gate) => Some(gate),
                    None => job::review_cap_gate(
                        runtime_root,
                        &repo,
                        item(),
                        &decision,
                        &caps,
                        &advisories,
                    )?,
                };
            decision = bounded.unwrap_or(decision);
        }
        if decision.gate.is_some() && decision.protocol.is_some() {
            let report = self.review_mode_report(runtime_root, target, work_item, &decision)?;
            forecasts.review_mode = report;
        }
        let choice = forecasts.review_mode.as_ref();
        if choice.and_then(|report| report.get("choice")) == Some(&text("review")) {
            // The step stops at the cap instead of starting this review.
            if let Some(capped) =
                job::external_review_cap_gate(&repo, item(), &decision, &caps, &[])?
            {
                decision = capped;
                forecasts.review_mode = None;
            }
        }
        if decision.gate.is_some() && decision.protocol.is_some() {
            forecasts.pr_report =
                job::pr_report_forecast(runtime_root, target, work_item, &decision)?;
            let automated = functional_options(self.effective())?.automated;
            forecasts.functional = job::functional_forecast(
                runtime_root,
                target,
                work_item,
                &decision,
                automated,
                self.interrupts,
            )?;
        }
        Ok((decision, forecasts))
    }

    fn review_mode_report(
        &mut self,
        runtime_root: &Path,
        target: &ManagedRepository,
        work_item: Option<&WorkItemView>,
        decision: &Decision,
    ) -> Result<Option<Value>> {
        let settings = self.effective();
        let routes = routing_options(self.args, settings, runtime_root, false, self.interrupts);
        let routes = match routes {
            // A step refuses such a route. This command never does.
            Err(Failure::Refused(error)) if error.kind.is_a(ErrorKind::RoutingConfigError) => {
                no_overrides()
            }
            routes => routes?,
        };
        let reviewer = self.reviewer_options(&target.root, runtime_root)?;
        let mode = self.review_mode_options(&target.root, runtime_root)?;
        let options = ReviewOptions {
            mode: &mode.mode,
            source: mode.source,
            reviewer: reviewer.as_ref().map(|reviewer| reviewer.harness.as_str()),
            routes: &routes,
        };
        let id = work_item.map(|item| item.work_item_id.as_str());
        let repo = Repo::from(target);
        Ok(job::review_mode_report(
            runtime_root,
            &repo,
            id,
            decision,
            &options,
            self.interrupts,
        )?)
    }

    fn print_pending_jobs(
        &mut self,
        pending: &[PendingJob],
        details: &[Vec<(String, Value)>],
    ) -> Result<()> {
        if pending.is_empty() {
            return Ok(());
        }
        self.out.line(&format!(
            "pending job files: {} -- `step`/`run` refuse until each is cleared",
            pending.len()
        ));
        for (job, details) in pending.iter().zip(details) {
            let status = job.status.as_deref().filter(|status| !status.is_empty());
            self.out.line(&format!(
                "  pending job: {} ({}) -- {}; clear it with: {}",
                job.job_id,
                status.unwrap_or("unreadable"),
                job.reason,
                job.clearing_command
            ));
            let found = |name: &str| {
                let found = details.iter().find(|(key, _)| key == name);
                found.map(|(_, value)| value).filter(|value| value.truthy())
            };
            if let Some(activity) = found("activity_text") {
                let line = format!("    activity: {}", activity.py_str()?);
                self.out.line(&line);
            }
            if let Some(diagnosis) = found("stream_diagnosis") {
                for line in diagnosis_lines(diagnosis)? {
                    self.out.line(&format!("    {line}"));
                }
            }
        }
        Ok(())
    }

    fn print_last_job(&mut self, last_job: Option<&Value>) -> Result<()> {
        let Some(last) = last_job else {
            return Ok(());
        };
        let (id, status) = (text_of(last, "job_id")?, text_of(last, "status")?);
        self.out.line(&format!("last job: {id} ({status})"));
        for line in diagnosis_lines(item(last, "stream_diagnosis")?)? {
            self.out.line(&format!("  {line}"));
        }
        Ok(())
    }

    fn print_decision(
        &mut self,
        decision: &Decision,
        forecasts: &Forecasts,
        preflight: Option<&Value>,
        refusal: &str,
    ) -> Result<()> {
        if let Some(found) = preflight {
            let gate = match item(found, "gate")? {
                Value::None => String::new(),
                gate => format!(" ({})", gate.py_str()?),
            };
            let (action, detail) = (text_of(found, "action")?, text_of(found, "detail")?);
            self.out
                .line(&format!("repository preflight: {action}{gate} -- {detail}"));
        }
        let phase = match &decision.observed_phase {
            Phase::NoPhase => "NO_PHASE",
            Phase::Named(name) => name,
        };
        self.out.line(&format!("phase: {phase}"));
        if let Some(info) = &decision.protocol {
            self.print_protocol(info);
        }
        for line in &decision.evidence {
            self.out.line(&format!("  evidence: {line}"));
        }
        self.out.line(&format!("reason: {}", decision.reason));
        if let Some(report) = &forecasts.review_mode {
            self.print_review_mode(report)?;
        }
        if let Some(forecast) = &forecasts.pr_report {
            self.print_pr_report(forecast)?;
        }
        if let Some(forecast) = &forecasts.functional {
            self.print_functional(forecast)?;
        }
        if let Some(gate) = &decision.gate {
            let required = &gate.what_is_required;
            self.out
                .line(&format!("human gate -- what is required: {required}"));
            if let Some(artifact) = &gate.artifact_path {
                self.out.line(&format!("  artifact: {artifact}"));
            }
            let command = &gate.safe_resume_command;
            self.out.line(&format!("  safe resume command: {command}"));
            return Ok(());
        }
        let Some(action) =
            (decision.action.as_ref()).filter(|_| decision.automatic || decision.declined)
        else {
            self.out
                .line("no action at this phase (e.g. LEGACY_READY or MILESTONE_COMPLETE)");
            return Ok(());
        };
        if !decision.automatic {
            self.out.line(&format!(
                "declined by this generation (automation-safe, but not automated here): {}",
                action.command
            ));
            return Ok(());
        }
        self.out
            .line(&format!("next automatic action: {}", action.command));
        if let Some(addendum) = &action.task_addendum {
            self.out.line(&format!("  task addendum: {addendum}"));
        }
        if !refusal.is_empty() {
            self.out.line(&format!(
                "  the last job ended without progress; its worker reported: {refusal}"
            ));
        }
        Ok(())
    }

    fn print_protocol(&mut self, info: &ProtocolInfo) {
        let shown = |value: &Option<String>| value.clone().unwrap_or_else(|| "None".to_owned());
        self.out.line(&format!(
            "workflow mode: protocol (Workflow {}, protocol {})",
            shown(&info.release),
            shown(&info.protocol_version)
        ));
        self.out.line(&format!(
            "  protocol row {}: disposition {}, action {}",
            info.row,
            info.disposition,
            info.action_id.as_deref().unwrap_or("none")
        ));
        if !info.alternatives.is_empty() {
            let alternatives = info.alternatives.join(", ");
            self.out.line(&format!("  alternatives: {alternatives}"));
        }
    }

    fn print_review_mode(&mut self, report: &Value) -> Result<()> {
        self.out.line(&format!(
            "review mode: {} (from {}), {} stage",
            text_of(report, "mode")?,
            text_of(report, "source")?,
            text_of(report, "stage")?
        ));
        self.out.line(&match text_of(report, "choice")?.as_str() {
            "review" => format!(
                "  the next step runs the {} review{}",
                text_of(report, "harness")?,
                if is_true(report, "lowered") {
                    ", lowered policy: labelled review.lowered"
                } else {
                    ""
                }
            ),
            "gate" => {
                "  the next step stops at the ordinary gate for an external verdict".to_owned()
            }
            _ => format!(
                "  the next step stops at review_mode_unavailable: {}",
                text_of(report, "reason")?
            ),
        });
        Ok(())
    }

    fn print_pr_report(&mut self, forecast: &Value) -> Result<()> {
        let wait = if is_true(forecast, "waits") {
            " It first waits while the checks are pending and ci_green is unmet."
        } else {
            ""
        };
        let repeat = if is_true(forecast, "last_report") {
            " A report was already sent: if GitHub's answer is the same, the step stops (reported; \
             the report changed nothing -- pr_report_unchanged)."
        } else {
            ""
        };
        self.out.line(&format!(
            "pull request report: the next step queries pull request #{} for commit {} and \
             reports it to the Workflow (row {}).{wait}{repeat}",
            text_of(forecast, "pull_request")?,
            short(forecast, "queried_commit")?,
            text_of(forecast, "row")?
        ));
        Ok(())
    }

    fn print_functional(&mut self, forecast: &Value) -> Result<()> {
        let next = text_of(forecast, "next")?;
        self.out.line(&if next == "run" {
            format!(
                "functional review: the next step runs the tester on head {} (checklist blob {}), \
                 flows {}",
                short(forecast, "head")?,
                short(forecast, "checklist_blob")?,
                joined(forecast, "flows")?
            )
        } else {
            let detail = if is_true(forecast, "detail") {
                format!(" ({})", text_of(forecast, "detail")?)
            } else {
                String::new()
            };
            format!(
                "functional review: the next step stops at {next} without running the \
                 tester{detail}"
            )
        });
        let previous = item(forecast, "previous")?;
        if *previous != Value::None {
            self.out.line(&format!(
                "  the previous tester job {} ended {} at head {}; {} run(s) ended with findings",
                text_of(previous, "job_id")?,
                text_of(previous, "outcome")?,
                short(previous, "head")?,
                text_of(forecast, "rounds")?
            ));
        }
        if let Some(Value::List(refused)) = forecast.get("refused").filter(|list| list.truthy()) {
            let mut shown = Vec::new();
            for entry in refused {
                let (pattern, reason) = (text_of(entry, "pattern")?, text_of(entry, "reason")?);
                shown.push(format!("{pattern} ({reason})"));
            }
            self.out.line(&format!(
                "  .gitignore patterns the sandbox does not make writable: {}",
                shown.join("; ")
            ));
        }
        if is_true(forecast, "kept_sandboxes") {
            let kept = joined(forecast, "kept_sandboxes")?;
            self.out
                .line(&format!("  a sandbox kept by an earlier breach: {kept}"));
        }
        Ok(())
    }
}
