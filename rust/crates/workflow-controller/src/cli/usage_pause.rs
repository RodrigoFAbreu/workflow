//! What the usage budget does to `step` and `run`: the gate that admits a job, the event of a pause,
//! and the pause of `run`, which waits with no lock held.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;
use workflow_platform::process::Interrupted;

use super::usage::{usage_event_fields, EventFields};
use super::usage_text::{local_time, usage_hold_message, UsageWaitInterrupted};
use super::{io, BudgetClock, Failure, Invocation, Result};
use crate::gitrepo::subprocess::environ;
use crate::job::{self, text_of, RunLog, UsageHold};
use crate::managed_repo::ManagedRepository;
use crate::pynum::Num;
use crate::review;
use crate::route_select::{usage_provider, Admission};
use crate::routing::ResolvedRoute;
use crate::runtime::evidence;
use crate::settings::EffectiveSettings;
use crate::usage::{self, AdmissionRequest, Limits, PROVIDER_CLAUDE, PROVIDER_CODEX};
use crate::value::{Pairs, Value};
use crate::verify_command::codex_home;

/// The start of the lines about a limit that a worker met. They never say that nothing was started.
pub(super) const LIMIT_STOP_PREFIX: &str =
    "workflow-controller: stopped at the usage limit reached mid-job: the worker ran and changed \
     nothing, so the step can be repeated";

/// The pauses of one `run`.
#[derive(Debug, Default)]
pub(super) struct UsagePause {
    /// An attempt was held, so the next one that is admitted says that the run goes on.
    held: bool,
    /// How long this step waited already, in seconds.
    pub(super) waited: f64,
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// The limits of a provider in the settings.
fn limits(settings: &EffectiveSettings, provider: &str) -> Result<Limits> {
    let values = Value::Dict(settings.values.clone());
    let limits = usage::limits_from_values(&values, &text(provider), &Value::None)?;
    Ok(limits)
}

/// [`usage_event_fields`] of an event in `run`.
fn event_fields(
    provider: &str,
    repository: &Path,
    run: &RunLog<'_>,
    hold: Option<&UsageHold>,
    token: Option<&str>,
) -> Pairs {
    usage_event_fields(EventFields {
        provider: text(provider),
        repository: text(path_text(repository)),
        run_id: text(run.run_id()),
        hold,
        token: token.map_or(Value::None, text),
    })
}

fn append(root: &Path, event: &str, now: f64, fields: &Pairs) -> job::Result<()> {
    usage::append_event(root, event, &Value::Float(now), fields, &usage::notify)?;
    Ok(())
}

/// `_usage_gate`: asks the budget for one job at a time.
pub(super) struct Gate<'a> {
    runtime_root: &'a Path,
    root: &'a Path,
    settings: &'a EffectiveSettings,
    run: RunLog<'static>,
    budget: &'a dyn BudgetClock,
    pause: Option<&'a mut UsagePause>,
}

impl<'a> Gate<'a> {
    /// `None` when the setting `usage.enabled` is off. `pause` is that of `run`.
    pub(super) fn new(
        runtime_root: &'a Path,
        root: &'a Path,
        settings: &'a EffectiveSettings,
        run: RunLog<'static>,
        budget: &'a dyn BudgetClock,
        pause: Option<&'a mut UsagePause>,
    ) -> Result<Option<Self>> {
        let is_on = limits(settings, PROVIDER_CLAUDE)?.enabled;
        Ok(is_on.then_some(Gate {
            runtime_root,
            root,
            settings,
            run,
            budget,
            pause,
        }))
    }

    /// Reserves the forecast of a job on `route`, or says why it must wait. The readings of Codex are
    /// taken anew on every call, so that what others used meanwhile counts.
    pub(super) fn admit(
        &mut self,
        route: &ResolvedRoute,
        provider: &'static str,
    ) -> job::Result<Admission<UsageHold>> {
        let values = Value::Dict(self.settings.values.clone());
        let limits = usage::limits_from_values(&values, &text(provider), &Value::None)?;
        let mut readings = Vec::new();
        if provider == PROVIDER_CODEX {
            let mut homes = vec![codex_home(&environ())?];
            homes.extend(review::retained_codex_homes(self.runtime_root));
            readings = usage::read_codex_homes(homes)?;
        }
        let request = AdmissionRequest {
            provider,
            role: &text(&route.role),
            model: &route.model.clone().map_or(Value::None, Value::Str),
            repository: &text(path_text(self.root)),
            run_id: &text(self.run.run_id()),
            limits: &limits,
            now: &Value::Float(self.budget.now()),
            readings: &readings,
            reserve: true,
        };
        let admission = usage::admit(self.runtime_root, request)?;
        if let Some(hold) = admission.hold {
            return Ok(Admission::Hold(UsageHold::new(hold, Vec::new())));
        }
        if let Some(pause) = self.pause.as_mut().filter(|pause| pause.held) {
            pause.held = false;
            let token = admission.token.as_deref();
            let fields = event_fields(provider, self.root, &self.run, None, token);
            self.run
                .event("usage_resumed", &Value::Dict(fields.clone()));
            let now = self.budget.now();
            append(self.runtime_root, "usage_resumed", now, &fields)?;
        }
        Ok(Admission::Token(admission.token))
    }
}

/// `_mid_job_hold`: the hold of a job that met the limit and changed nothing. It ends with the reset
/// that the job saw, also when the budget is off.
pub(super) fn mid_job_hold(record: &Value, fact: &Value) -> Result<UsageHold> {
    let window = match fact.get("window") {
        Some(Value::Str(window)) if !window.is_empty() => window.as_str(),
        _ => "unknown",
    };
    let harness = record.get("worker_route").and_then(|r| r.get("harness"));
    let provider = match harness {
        Some(Value::Str(harness)) => usage_provider(harness)?,
        _ => PROVIDER_CLAUDE,
    };
    let job_id = text_of(record, "job_id")?;
    Ok(UsageHold {
        provider: provider.to_owned(),
        window: window.to_owned(),
        percent: Value::Float(100.0),
        forecast: Value::Float(0.0),
        resume_at: fact.get("resets_at").cloned().unwrap_or(Value::None),
        reason: format!("job {job_id} reached the {window} usage limit mid-job"),
        waitable: true,
        resets_at: Value::None,
        outstanding: false,
        preflight_events: Vec::new(),
        mid_job: true,
    })
}

/// `_interrupted_job_line`: what the user reads about a job that ended without a result.
pub(super) fn interrupted_job_line(record: &Value) -> Result<String> {
    let fact = record.get("usage_limit").unwrap_or(&Value::None);
    if let Some(resets_at) = fact
        .get("resets_at")
        .filter(|_| job::usage_limit_valid(fact))
    {
        return Ok(format!(
            "{LIMIT_STOP_PREFIX} -- the reset is at {}; a new `step` or `run` repeats it",
            local_time(resets_at)?
        ));
    }
    Ok(format!(
        "workflow-controller: job {} was interrupted and changed nothing; a new `step` repeats it",
        text_of(record, "job_id")?
    ))
}

fn number(value: &Value) -> Num {
    Num::from_value(value).unwrap_or(Num::from(0))
}

impl Invocation<'_> {
    /// `_usage_paused`: the event of a pause, in the log of the run and in that of the budget.
    pub(super) fn usage_paused(
        &self,
        runtime_root: &Path,
        target: &ManagedRepository,
        hold: &UsageHold,
        waiting_until: Option<&Num>,
    ) -> Result<()> {
        let run = self.run_log();
        let fields = event_fields(&hold.provider, &target.root, &run, Some(hold), None);
        let events = hold.preflight_events.iter().map(text).collect();
        let mut told = fields.clone();
        told.extend(evidence(vec![
            ("waitable", Value::Bool(hold.waitable)),
            (
                "waiting_until",
                waiting_until.map_or(Value::None, |until| until.clone().into()),
            ),
            ("preflight_events", Value::List(events)),
        ]));
        run.event("usage_paused", &Value::Dict(told));
        append(runtime_root, "usage_paused", self.budget.now(), &fields)?;
        Ok(())
    }

    /// `_usage_wait`: waits for the end of `hold` when that ends by itself, and soon enough. Then the
    /// whole step is to begin again. `false` ends the run: the user has read why.
    pub(super) fn usage_wait(
        &self,
        runtime_root: &Path,
        target: &ManagedRepository,
        hold: &UsageHold,
        pause: &mut UsagePause,
    ) -> Result<bool> {
        // One that came before the pause is no Ctrl-C in it.
        self.interrupts.check()?;
        let limits = limits(self.effective(), PROVIDER_CLAUDE)?;
        let now = self.budget.now();
        if !hold.waitable || hold.resume_at == Value::None {
            self.usage_paused(runtime_root, target, hold, None)?;
            io::error_line(&usage_hold_message(hold, None)?);
            return Ok(false);
        }
        let until = number(&hold.resume_at).add(&number(&limits.resume_grace_seconds))?;
        let wait = (until.to_f64()? - now).max(0.0);
        if pause.waited + wait <= number(&limits.max_wait_seconds).to_f64()? {
            self.usage_paused(runtime_root, target, hold, Some(&until))?;
            pause.held = true;
            if let Err(Interrupted) = self.usage_pause(until.to_f64()?) {
                return Err(Failure::UsageWaitInterrupted(UsageWaitInterrupted {
                    deadline: local_time(&until.into())?,
                    mid_job: hold.mid_job,
                }));
            }
            pause.waited += self.budget.now() - now;
            return Ok(true);
        }
        self.usage_paused(runtime_root, target, hold, None)?;
        if hold.mid_job {
            io::error_line(&format!(
                "{LIMIT_STOP_PREFIX} -- the reset is at {} and waiting for it would exceed \
                 usage.max_wait_seconds ({} s); run again after it",
                local_time(&hold.resume_at)?,
                limits.max_wait_seconds.py_str()?
            ));
        } else {
            let line = usage_hold_message(hold, Some(&limits.max_wait_seconds))?;
            io::error_line(&line);
        }
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(harness: Option<&str>) -> Value {
        let mut fields = vec![("job_id", text("c23d-job"))];
        if let Some(harness) = harness {
            let route = evidence(vec![("harness", text(harness))]);
            fields.push(("worker_route", Value::Dict(route)));
        }
        Value::Dict(evidence(fields))
    }

    #[test]
    fn the_hold_of_a_job_that_met_the_limit_ends_with_its_reset() {
        let reset = Value::Int("1790287800".into());
        let window = |window| {
            Value::Dict(evidence(vec![
                ("window", window),
                ("resets_at", reset.clone()),
            ]))
        };
        let five_hours = window(text("five_hour"));
        for (harness, provider) in [
            (None, "claude"),
            (Some("claude-code"), "claude"),
            (Some("codex"), "codex"),
        ] {
            let hold = mid_job_hold(&record(harness), &five_hours).ok().unwrap();
            assert_eq!(
                (hold.provider.as_str(), hold.window.as_str()),
                (provider, "five_hour")
            );
            assert_eq!(hold.resume_at, reset);
            assert!(hold.mid_job && hold.waitable);
        }
        let hold = mid_job_hold(&record(None), &window(Value::None))
            .ok()
            .unwrap();
        assert_eq!(hold.window, "unknown");
        assert!(mid_job_hold(&record(Some("no-such")), &five_hours).is_err());
    }

    #[test]
    fn a_job_that_ended_without_a_result_is_told_by_its_name() {
        let line = interrupted_job_line(&record(None)).ok().unwrap();
        assert!(line.ends_with(
            "job c23d-job was interrupted and changed nothing; a new `step` repeats it"
        ));
    }
}
