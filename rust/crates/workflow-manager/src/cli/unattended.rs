//! `retention-cleanup --unattended`: the run that the adopted unattended policy authorises, with
//! its audit file and its JSON document.

use std::cell::RefCell;

use workflow_core::clock::SystemClock;
use workflow_core::errors::WorkflowError;
use workflow_core::ids::{IdSource, SystemIds};
use workflow_core::pyfmt::os::path_text;
use workflow_pyvalue::value::Value;

use super::cleanup::refuse;
use super::failure::Result;
use super::{io, Cli, Ending, Output};
use crate::retention_cleanup::{measured, plan_digest, preview_lines, select, Plan, Refusal};
use crate::retention_prune::{self as prune, Limits};
use crate::retention_run::{self as run, ObserverError, Verdict};
use crate::retention_unattended::{
    deleted_line, open_audit, prunes, write_once, Details, Environment, OpenError, Pruned,
    Recorded, Run, Sources, Step,
};

/// The refusal of a run whose first audit line cannot be written.
fn unrecorded(failed: ObserverError) -> Ending {
    refuse(&Refusal {
        cause: failed.cause,
        step: failed.step.unwrap_or_default(),
    })
}

fn nothing_eligible(plan: &Plan) -> String {
    let left = plan.reached.iter();
    let left: Vec<String> = left.map(|key| measured(key, &plan.before, plan)).collect();
    let skipped: Vec<&str> = plan.skipped.iter().map(|(id, _)| id.as_str()).collect();
    let skipped = match skipped.is_empty() {
        true => String::new(),
        false => format!(", skipped: {}", skipped.join(", ")),
    };
    format!(
        "retention cleanup: nothing eligible ({}; no item is eligible{skipped}; running it again \
         will not help)",
        left.join(", ")
    )
}

/// Prints a line of progress at once: to stderr when stdout is for the document.
fn progress(
    json: bool,
    output: &mut Output,
) -> impl FnMut(&str) -> std::result::Result<(), WorkflowError> + '_ {
    move |line| match json {
        true => io::note(line),
        false => output.flushed_line(line),
    }
}

impl Cli<'_> {
    pub(super) fn unattended_cleanup(
        &self,
        installed: &Value,
        output: &mut Output,
    ) -> Result<Ending> {
        let target = self.target();
        let json = self.options.json;
        let run_id = SystemIds.next_hex()?;
        let sources = Sources {
            clock: &SystemClock,
            run_id: &run_id,
            write: &write_once,
        };
        // Before the checks: a refusal of theirs is a line of it.
        let audit = match open_audit(target, &Environment::of_process(), sources) {
            Ok(audit) => audit,
            Err(OpenError::Refusal(found)) => return Ok(refuse(&found)),
            Err(OpenError::Python(error)) => return Err(error.into()),
        };
        // It owns the script that every call starts, so it lives until the end.
        let cleared = match self.preflight(installed, true)? {
            Ok(cleared) => cleared,
            Err(found) => {
                let details = Details {
                    error: Some(&found.cause),
                    ..Details::default()
                };
                let told = audit.line(Step::Preflight, Verdict::Refused, details);
                let Err(failed) = told else {
                    return Ok(refuse(&found));
                };
                io::error_line(&format!("error: {}", found.cause));
                io::error_line(&format!(
                    "error: the audit file could not record this refusal: {}",
                    failed.cause
                ));
                io::error_line(&format!("next: {}", found.step));
                return Ok(Ending::Status(2));
            }
        };
        // From here on the report tells a Ctrl-C.
        self.interrupts.check()?;

        let plan = select(&cleared.state, &cleared.report);
        let unattended = cleared.state.unattended.as_ref().unwrap_or(&Value::None);
        let prune_on = prunes(unattended);
        let audit_where = path_text(audit.path());

        // A plan without a reached threshold has nothing to do, and no line.
        let digest = plan.outcome.map(|_| plan_digest(&plan));
        let line = Details {
            policy_digest: Some(&plan.policy_digest),
            plan_digest: digest.as_deref(),
            ..Details::default()
        };
        let steps = RefCell::new(Vec::new());
        let mut cleanup = None;
        if !plan.items.is_empty() {
            if let Err(failed) = audit.line(Step::Plan, Verdict::Started, line) {
                return Ok(unrecorded(failed));
            }
            let mut observe = |event: &run::Event| {
                steps.borrow_mut().push(Recorded::of(event));
                let details = Details {
                    item_id: Some(event.item_id),
                    engine_code: event.engine_code,
                    error: event.text,
                    ..line
                };
                audit.line(Step::Cleanup(event.step), event.result, details)
            };
            let settings = run::Settings {
                unattended: true,
                observer: Some(&mut observe),
                audit_where: &audit_where,
                closing: prune_on.then_some(""),
                ..run::Settings::default()
            };
            cleanup = Some(run::run(
                target,
                &plan,
                cleared.script.path(),
                settings,
                &mut progress(json, output),
                self.interrupts,
            )?);
        } else if plan.outcome.is_some() {
            if let Err(failed) = audit.line(Step::Plan, Verdict::NothingEligible, line) {
                return Ok(unrecorded(failed));
            }
            if !json {
                output.line(&nothing_eligible(&plan));
            }
        } else if !json {
            output.lines(&preview_lines(&plan, target, &[]));
        }

        let stopped = cleanup.as_ref().is_some_and(|done| done.exit_code != 0);
        let pruned = if !prune_on {
            Pruned::Disabled
        } else if stopped {
            Pruned::NotAttempted
        } else {
            // Nothing is deleted after a line that was lost.
            output.refuse_lost()?;
            let mut observe = |event: &prune::Event| {
                let details = Details {
                    policy_digest: Some(&plan.policy_digest),
                    plan_digest: event.plan_digest,
                    item_id: event.item_id,
                    engine_code: event.engine_code,
                    error: event.text,
                };
                audit.line(Step::Prune(event.step), event.result, details)
            };
            let settings = prune::Settings {
                observer: Some(&mut observe),
                audit_where: &audit_where,
                ..prune::Settings::default()
            };
            let limits = Limits::of(unattended);
            let mut emit = progress(json, output);
            let done = prune::run_phase(
                target,
                limits,
                &plan.policy_digest,
                cleared.script.path(),
                settings,
                &mut emit,
                self.interrupts,
            )?;
            if done.outcome == prune::Outcome::NothingToPrune {
                emit(&format!(
                    "retention prune: nothing to prune (ttl_days {}, at most {} per run)",
                    limits.ttl_days, limits.cap
                ))?;
                for (id, why) in done.plan.iter().flat_map(|plan| &plan.skipped) {
                    emit(&format!("  skipped: {id} ({why})"))?;
                }
            } else if let Some(line) = deleted_line(&done) {
                emit(&line)?;
            }
            Pruned::Ran(Box::new(done))
        };

        let steps = steps.into_inner();
        let run = Run {
            plan: &plan,
            digest: digest.as_deref(),
            cleanup: cleanup.as_ref(),
            steps: &steps,
            pruned: &pruned,
            unattended,
        };
        let failure = run.failure();
        if !json && (!plan.items.is_empty() || audit.lines() > 0 || failure.is_some()) {
            output.flushed_line(&format!("  audit: {audit_where}"))?;
        }
        if let Some((error, next_step)) = failure {
            io::note(&format!("error: {error}"))?;
            io::note(&format!("next: {next_step}"))?;
        }
        if json {
            output.document(&format!("{}\n", run.document(&audit)?));
        }
        Ok(Ending::Reported(run.exit_code()))
    }
}
