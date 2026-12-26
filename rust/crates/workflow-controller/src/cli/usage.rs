//! The command `usage`: what the budget looks like, and the gate that workers outside this program
//! share with it. It writes the usage record and its events, and marks the jobs that it charges.

use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupted;

use super::usage_text::{local_time, usage_hold_message, UsageWaitInterrupted};
use super::usage_view::{
    dict, fixed, number, refresh_block, refresh_lines, text, usage_view, view_lines, Context,
};
use super::{io, Failure, Invocation, Result, EXIT_OK, EXIT_USAGE_PAUSED};
use crate::gitrepo::subprocess::environ;
use crate::job::{Accounts, UsageHold};
use crate::managed_repo::resolve_repository_root;
use crate::runtime;
use crate::self_copy::recorded_path;
use crate::telemetry::item;
use crate::usage::{
    self, AdmissionRequest, ClaudeSource, Completion, Limits, CODEX_FILES_SCANNED, FIVE_HOUR,
    PROVIDERS, PROVIDER_CLAUDE, PROVIDER_CODEX, WEEKLY,
};
use crate::usage_probe::{self, Refresh};
use crate::value::{DumpOptions, Value};
use crate::verify_command::{claude_home, codex_home};

/// A file that cannot be used.
const EXIT_USAGE: u8 = 2;
/// No reservation has the token.
const EXIT_TOKEN_UNKNOWN: u8 = 1;
/// A probe of `--refresh` read nothing.
const EXIT_PROBE_FAILED: u8 = 1;

/// The longest single pause of `--wait`, in seconds.
const WAIT_SLICE: f64 = 1.0;

/// The outcome of a `--check` or a `--wait`.
struct Answer<'a> {
    provider: &'a str,
    token: Option<String>,
    /// `None` when the budget is off.
    forecast: Option<[Value; 2]>,
    /// What the admission did not look at.
    notes: Vec<String>,
    hold: Option<UsageHold>,
    waited: f64,
    /// The setting that a longer wait would exceed.
    max_wait_seconds: Option<&'a Value>,
}

/// The fields that every usage event has.
pub(super) struct EventFields<'a> {
    pub(super) provider: Value,
    pub(super) repository: Value,
    pub(super) run_id: Value,
    pub(super) hold: Option<&'a UsageHold>,
    pub(super) token: Value,
}

/// `_usage_event_fields`
pub(super) fn usage_event_fields(of: EventFields<'_>) -> Vec<(String, Value)> {
    let hold = of.hold;
    let held = |pick: fn(&UsageHold) -> Value| hold.map_or(Value::None, pick);
    let mut fields = vec![
        ("provider", of.provider),
        ("window", held(|hold| text(hold.window.as_str()))),
        ("percent", held(|hold| hold.percent.clone())),
        ("forecast", held(|hold| hold.forecast.clone())),
        ("resume_at", held(|hold| hold.resume_at.clone())),
        ("reason", held(|hold| text(hold.reason.as_str()))),
        ("token", of.token),
        ("repository", of.repository),
        ("run_id", of.run_id),
    ];
    // Only the hold of a cap has it.
    let resets_at = held(|hold| hold.resets_at.clone());
    if resets_at != Value::None {
        fields.push(("window_resets_at", resets_at));
    }
    runtime::evidence(fields)
}

fn hold_value(hold: &UsageHold) -> Value {
    dict(vec![
        ("provider", text(hold.provider.as_str())),
        ("window", text(hold.window.as_str())),
        ("percent", hold.percent.clone()),
        ("forecast", hold.forecast.clone()),
        ("resume_at", hold.resume_at.clone()),
        ("reason", text(hold.reason.as_str())),
        ("waitable", Value::Bool(hold.waitable)),
        ("resets_at", hold.resets_at.clone()),
        ("outstanding", Value::Bool(hold.outstanding)),
    ])
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, text)
}

/// `_usage_fresh_readings`: what the provider's own files say now. Claude has none.
fn fresh_readings(provider: &str) -> Result<Vec<Value>> {
    if provider != PROVIDER_CODEX {
        return Ok(Vec::new());
    }
    let home = codex_home(&environ())?;
    Ok(usage::read_codex_home(&home, CODEX_FILES_SCANNED)?)
}

/// The readings of both windows as the list that a completion takes.
fn values(readings: Value) -> Value {
    match readings {
        Value::Dict(windows) => Value::List(windows.into_iter().map(|(_, value)| value).collect()),
        other => other,
    }
}

impl Invocation<'_> {
    /// `cmd_usage`. It needs no pinned program: it writes no record of its own.
    pub(super) fn usage(&mut self) -> Result<u8> {
        let (root, row) = self.runtime_root_and_row()?;
        runtime::ensure_runtime_root(&root, row)?;
        let (renew, release) = (self.recordable("renew")?, self.recordable("release")?);
        let is_gate = self.args.flag("check") || self.args.flag("wait");
        // Every form can send a notification, but the plain view only when it settles something.
        let warn = is_gate || renew.is_some() || release.is_some();
        self.install_notifier(&root, warn);
        if let Some(token) = renew {
            self.usage_renew(&root, &token)
        } else if let Some(token) = release {
            self.usage_release(&root, &token)
        } else if is_gate {
            self.usage_check_or_wait(&root)
        } else {
            self.usage_show(&root)
        }
    }

    /// The text of an option that goes into the usage record or its events, where only UTF-8 can
    /// stand.
    fn recordable(&self, dest: &str) -> Result<Option<String>> {
        let Some(given) = self.args.path(dest) else {
            return Ok(None);
        };
        let what = format!(
            "the value of --{}",
            dest.replace("usage_", "").replace('_', "-")
        );
        Ok(Some(recorded_path(&given, &what)?))
    }

    fn budget_now(&self) -> Value {
        Value::Float(self.budget.now())
    }

    fn usage_limits(&self, provider: &str) -> Result<Limits> {
        let settings = Value::Dict(self.effective().values.clone());
        let limits = usage::limits_from_values(&settings, &text(provider), &Value::None)?;
        Ok(limits)
    }

    /// `_usage_context`: a cap without its option is not evaluated.
    fn usage_context(&self) -> Result<Context> {
        let named =
            |dest| -> Result<Value> { Ok(self.recordable(dest)?.map_or(Value::None, text)) };
        let repository = match self.args.path("repo") {
            None => Value::None,
            Some(repo) => {
                let root = resolve_repository_root(&repo)?;
                text(recorded_path(&root, "the repository")?)
            }
        };
        Ok(Context {
            role: named("role")?,
            model: named("usage_model")?,
            repository,
            run_id: named("run_id")?,
        })
    }

    /// Charges the jobs that ended without it. A usage record that cannot be read is left to the
    /// caller, who meets it next.
    fn settle_usage(&self, root: &Path) -> Result<()> {
        let accounts = Accounts {
            runtime_root: root,
            now: &|| self.budget.now(),
            clock: &SystemClock,
        };
        accounts.settle(true)?;
        Ok(())
    }

    /// `_usage_show`
    fn usage_show(&mut self, root: &Path) -> Result<u8> {
        let context = self.usage_context()?;
        self.settle_usage(root)?;
        let providers = match self.args.text("provider") {
            Some(named) if PROVIDERS.contains(&named) => vec![named],
            _ => PROVIDERS.to_vec(),
        };
        let mut probes = Vec::new();
        if self.args.flag("refresh") {
            let env = environ();
            let (codex, claude) = (codex_home(&env)?, claude_home(&env)?);
            let options = Refresh::new(root, &codex, &claude);
            probes = usage_probe::refresh(&providers, &options, self.interrupts)?;
        }
        // After the probes: a window can end while they run.
        let now = self.budget.now();
        let mut views = Vec::new();
        for provider in providers {
            let fresh = fresh_readings(provider)?;
            if !fresh.is_empty() {
                usage::record_reading(root, &fresh)?;
            }
            let record = usage::snapshot(root, &Value::Float(now))?;
            let limits = self.usage_limits(provider)?;
            let mut view = usage_view(&record, provider, &limits, &context, now)?;
            if let Some(probe) = probes.iter().find(|probe| probe.provider == provider) {
                let block = refresh_block(probe, &view, now)?;
                if let Value::Dict(fields) = &mut view {
                    fields.push(("refresh".to_owned(), block));
                }
            }
            views.push((provider, view));
        }
        let status = if probes.iter().all(|probe| probe.outcome == "ok") {
            EXIT_OK
        } else {
            EXIT_PROBE_FAILED
        };
        if self.args.flag("json") {
            let answer = dict(vec![("at", Value::Float(now)), ("providers", dict(views))]);
            self.out.json(&answer, &DumpOptions::SORTED)?;
            return Ok(status);
        }
        for (provider, view) in &views {
            let mut lines = view_lines(view, provider)?;
            if let Some(block) = view.get("refresh") {
                lines.extend(refresh_lines(block)?);
            }
            self.out.line(&lines.join("\n"));
        }
        Ok(status)
    }

    /// `_usage_manual_event`
    fn usage_event(
        &self,
        root: &Path,
        name: &str,
        provider: &str,
        context: &Context,
        hold: Option<&UsageHold>,
        token: Option<&str>,
    ) -> Result<()> {
        let fields = usage_event_fields(EventFields {
            provider: text(provider),
            repository: context.repository.clone(),
            run_id: context.run_id.clone(),
            hold,
            token: optional(token),
        });
        usage::append_event(root, name, &self.budget_now(), &fields, &usage::notify)?;
        Ok(())
    }

    /// `_usage_gate_output`: the answer and its exit code. In text only the token, or `go`, is on
    /// stdout, so that a script can take it from there.
    fn usage_answer(&mut self, answer: Answer<'_>, context: &Context) -> Result<u8> {
        let mut notes = answer.notes;
        notes.push(match &context.repository {
            Value::None => "repository cap not evaluated (no --repo)".to_owned(),
            repository => format!("repository cap evaluated for {}", repository.py_str()?),
        });
        notes.push(match &context.run_id {
            Value::None => "run cap not evaluated (no --run-id)".to_owned(),
            run_id => format!("run cap evaluated for run {}", run_id.py_str()?),
        });
        let message = match &answer.hold {
            Some(hold) => Some(usage_hold_message(hold, answer.max_wait_seconds)?),
            None => None,
        };
        let status = if answer.hold.is_some() {
            EXIT_USAGE_PAUSED
        } else {
            EXIT_OK
        };
        if self.args.flag("json") {
            let decision = if answer.hold.is_some() { "hold" } else { "go" };
            let forecast = answer
                .forecast
                .map(|[five_hour, weekly]| dict(vec![(FIVE_HOUR, five_hour), (WEEKLY, weekly)]));
            let answer = dict(vec![
                ("provider", text(answer.provider)),
                ("decision", text(decision)),
                ("token", optional(answer.token.as_deref())),
                ("forecast", forecast.unwrap_or(Value::None)),
                ("waited_seconds", Value::Float(answer.waited)),
                ("notes", Value::List(notes.into_iter().map(text).collect())),
                ("hold", answer.hold.as_ref().map_or(Value::None, hold_value)),
                ("message", optional(message.as_deref())),
            ]);
            self.out.json(&answer, &DumpOptions::SORTED)?;
            return Ok(status);
        }
        for note in notes {
            io::error_line(&format!("workflow-controller: usage: {note}"));
        }
        if let Some(message) = message {
            io::error_line(&message);
        } else if let Some(token) = &answer.token {
            self.out.line(token);
        } else if answer.forecast.is_some() {
            self.out.line("go");
        }
        Ok(status)
    }

    /// `_usage_check_or_wait`: asks the budget once, or again after each pause, because another
    /// worker can take what this one waited for.
    fn usage_check_or_wait(&mut self, root: &Path) -> Result<u8> {
        let provider = match self.args.text("provider") {
            Some(PROVIDER_CODEX) => PROVIDER_CODEX,
            _ => PROVIDER_CLAUDE,
        };
        let limits = self.usage_limits(provider)?;
        let context = self.usage_context()?;
        if !limits.enabled {
            let answer = Answer {
                provider,
                token: None,
                forecast: None,
                notes: vec!["usage.enabled is false: nothing was evaluated or reserved".to_owned()],
                hold: None,
                waited: 0.0,
                max_wait_seconds: None,
            };
            return self.usage_answer(answer, &context);
        }
        let started = self.budget.now();
        let mut has_paused = false;
        loop {
            self.settle_usage(root)?;
            // Nothing is reserved for a caller that is gone.
            self.interrupts.check()?;
            let now = self.budget.now();
            let request = AdmissionRequest {
                provider,
                role: &context.role,
                model: &context.model,
                repository: &context.repository,
                run_id: &context.run_id,
                limits: &limits,
                now: &Value::Float(now),
                readings: &fresh_readings(provider)?,
                reserve: self.args.flag("reserve"),
            };
            let admission = usage::admit(root, request)?;
            let notes = admission.notes.iter().map(Value::py_str);
            let mut answer = Answer {
                provider,
                token: admission.token,
                forecast: Some(admission.forecast),
                notes: notes.collect::<Result<_, WorkflowError>>()?,
                hold: admission.hold.map(|hold| UsageHold::new(hold, Vec::new())),
                waited: now - started,
                max_wait_seconds: None,
            };
            let Some(hold) = &answer.hold else {
                if has_paused {
                    let token = answer.token.as_deref();
                    self.usage_event(root, "usage_resumed", provider, &context, None, token)?;
                }
                answer.waited = self.budget.now() - started;
                return self.usage_answer(answer, &context);
            };
            self.usage_event(root, "usage_paused", provider, &context, Some(hold), None)?;
            let can_wait = self.args.flag("wait") && hold.waitable;
            if !can_wait || hold.resume_at == Value::None {
                return self.usage_answer(answer, &context);
            }
            let until = number(&hold.resume_at)? + number(&limits.resume_grace_seconds)?;
            if answer.waited + (until - now).max(0.0) > number(&limits.max_wait_seconds)? {
                answer.max_wait_seconds = Some(&limits.max_wait_seconds);
                return self.usage_answer(answer, &context);
            }
            has_paused = true;
            let deadline = local_time(&Value::Float(until))?;
            io::error_line(&format!(
                "workflow-controller: usage: held ({}); waiting until {deadline}",
                hold.reason
            ));
            if let Err(Interrupted) = self.usage_pause(until) {
                let mid_job = false;
                return Err(Failure::UsageWaitInterrupted(UsageWaitInterrupted {
                    deadline,
                    mid_job,
                }));
            }
        }
    }

    /// Waits until `until` on the clock of the budget.
    pub(super) fn usage_pause(&self, until: f64) -> Result<(), Interrupted> {
        loop {
            let remaining = until - self.budget.now();
            if remaining <= 0.0 {
                return Ok(());
            }
            self.budget
                .pause(remaining.min(WAIT_SLICE), self.interrupts)?;
        }
    }

    /// `_usage_renew`: extends a reservation, also one that has lapsed.
    fn usage_renew(&mut self, root: &Path, token: &str) -> Result<u8> {
        let seconds = self.usage_limits(PROVIDER_CLAUDE)?.reservation_seconds;
        let result = usage::renew(root, token, &seconds, &self.budget_now())?;
        let is_unknown = result == usage::UNKNOWN;
        let message = format!(
            "the token {token} is unknown or already accounted; nothing was renewed, and `usage \
             --release` cannot account an unknown manual token or further work behind an \
             already-settled token"
        );
        if self.args.flag("json") {
            let mut fields = vec![("token", text(token)), ("result", text(result))];
            if is_unknown {
                fields.push(("message", text(message)));
            }
            self.out.json(&dict(fields), &DumpOptions::SORTED)?;
        } else if is_unknown {
            io::error_line(&format!("error: {message}"));
        } else {
            self.out.line(result);
        }
        Ok(if is_unknown {
            EXIT_TOKEN_UNKNOWN
        } else {
            EXIT_OK
        })
    }

    /// `_usage_release`: charges what the worker behind the token used, once. A second release
    /// changes nothing.
    fn usage_release(&mut self, root: &Path, token: &str) -> Result<u8> {
        let now = self.budget_now();
        let stream = self.args.path("stream");
        let named = self.args.text("stream").unwrap_or_default();
        if stream.as_ref().is_some_and(|stream| !stream.is_file()) {
            io::error_line(&format!(
                "error: --stream {named} is not a readable file; nothing was accounted"
            ));
            return Ok(EXIT_USAGE);
        }
        let before = usage::snapshot(root, &now)?;
        let of = |section| before.get(section).and_then(|section| section.get(token));
        let held = of("reservations").or_else(|| of("lapsed"));
        let field = |key| held.and_then(|held| held.get(key)).cloned();
        let provider = match field("provider") {
            Some(Value::Str(provider)) => Some(provider),
            _ => None,
        };
        let is_foreign = |provider: &String| provider != PROVIDER_CLAUDE;
        if let Some(provider) = provider
            .as_ref()
            .filter(|p| stream.is_some() && is_foreign(p))
        {
            io::error_line(&format!(
                "error: --stream reads a Claude stream and the token {token} is a {provider} \
                 reservation; nothing was accounted"
            ));
            return Ok(EXIT_USAGE);
        }
        let outcome = self.args.text("outcome").unwrap_or(usage::OUTCOME_OK);
        let (stream_start, end) = if outcome == usage::OUTCOME_NOT_STARTED {
            (Value::None, Value::None)
        } else if let Some(stream) = &stream {
            let source = ClaudeSource::Path(stream);
            let (first, last) = usage::read_claude_stream_span(source, &Value::None)?;
            (values(first), values(last))
        } else if let Some(provider) = &provider {
            let fresh = fresh_readings(provider)?;
            if !fresh.is_empty() {
                usage::record_reading(root, &fresh)?;
            }
            let record = usage::snapshot(root, &now)?;
            let stored = usage::current_readings(&record, provider)?;
            (Value::None, values(stored))
        } else {
            (Value::None, Value::None)
        };
        let completion = Completion {
            end_readings: &end,
            outcome,
            now: &now,
            usage_block: &Value::None,
            stream_start: &stream_start,
        };
        let done = usage::complete(root, token, completion)?;
        if done.status == usage::COMPLETE_NOOP {
            return self.usage_not_released(token, done.status, done.reason);
        }

        let mut fields = usage_event_fields(EventFields {
            provider: optional(provider.as_deref()),
            repository: field("repository").unwrap_or(Value::None),
            run_id: field("run_id").unwrap_or(Value::None),
            hold: None,
            token: text(token),
        });
        // The charge, what the reservation held, and how the charge was found.
        let [percent, forecast, reason] = match &done.entry {
            None => [Value::None, Value::None, text(done.status)],
            Some(entry) => [
                item(entry, "charged")?.clone(),
                item(entry, "reserved_five_hour")?.clone(),
                item(entry, "delta")?.clone(),
            ],
        };
        for (key, value) in &mut fields {
            match key.as_str() {
                "percent" => *value = percent.clone(),
                "forecast" => *value = forecast.clone(),
                "reason" => *value = reason.clone(),
                _ => {}
            }
        }
        let at = self.budget_now();
        usage::append_event(root, "usage_released", &at, &fields, &usage::notify)?;
        if self.args.flag("json") {
            let answer = dict(vec![
                ("token", text(token)),
                ("status", text(done.status)),
                ("entry", done.entry.unwrap_or(Value::None)),
            ]);
            self.out.json(&answer, &DumpOptions::SORTED)?;
        } else if done.entry.is_none() {
            self.out.line("released; nothing charged");
        } else {
            self.out.line(&format!(
                "released; {} delta, charged {}%",
                reason.py_str()?,
                fixed(&percent, 1)?
            ));
        }
        Ok(EXIT_OK)
    }

    /// The answer for a token without a reservation: it was accounted before, or nobody knows it.
    fn usage_not_released(
        &mut self,
        token: &str,
        status: &str,
        reason: Option<&str>,
    ) -> Result<u8> {
        let is_known = reason == Some("already_settled");
        let message = if is_known {
            "already accounted; nothing changed".to_owned()
        } else {
            format!("the token {token} is unknown; nothing was accounted")
        };
        if self.args.flag("json") {
            let answer = dict(vec![
                ("token", text(token)),
                ("status", text(status)),
                ("reason", optional(reason)),
                ("message", text(message)),
            ]);
            self.out.json(&answer, &DumpOptions::SORTED)?;
        } else if is_known {
            self.out.line(&message);
        } else {
            io::error_line(&format!("error: {message}"));
        }
        Ok(if is_known {
            EXIT_OK
        } else {
            EXIT_TOKEN_UNKNOWN
        })
    }
}
