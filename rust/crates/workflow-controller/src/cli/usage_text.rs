//! What a command says about the usage budget: a hold, a time, and a pause that a Ctrl-C ended.

use super::Result;
use crate::job::UsageHold;
use crate::observe::Clock;
use crate::usage::PROVIDER_CODEX;
use crate::value::Value;

/// `_local_time`: local time with the epoch, or the epoch alone when the calendar ends before it.
pub(super) fn local_time(epoch: &Value) -> Result<String> {
    Ok(Clock::system().epoch_text(epoch)?)
}

/// The one line on stderr that explains exit code 17. `max_wait_seconds` is given when a wait would
/// have been longer than that.
pub(super) fn usage_hold_message(
    hold: &UsageHold,
    max_wait_seconds: Option<&Value>,
) -> Result<String> {
    let is_codex = hold.provider == PROVIDER_CODEX;
    let (budget, prefix) = if is_codex {
        ("Codex usage budget", "usage.codex_")
    } else {
        ("usage budget", "usage.")
    };
    let mut text = format!(
        "workflow-controller: stopped for the {budget}, nothing was started: {} -- ",
        hold.reason
    );
    if hold.window == "run_cap" {
        text +=
            &format!("no reset will lift this; raise {prefix}run_cap_percent or start a new run");
    } else if hold.window == "repository_cap" {
        let when = match &hold.resets_at {
            Value::None => {
                "run again after the five-hour window resets (the spending then falls)".to_owned()
            }
            resets_at => format!(
                "run again after the window resets at {} (the spending then falls)",
                local_time(resets_at)?
            ),
        };
        text += &format!(
            "a new run does not clear this repository's spending, which is counted per five-hour \
             window; {when}, or raise {prefix}repository_cap_percent"
        );
    } else if hold.resume_at != Value::None {
        let resume_at = local_time(&hold.resume_at)?;
        text += &format!("a timed pause: run again after the resume time {resume_at}");
        if let Some(seconds) = max_wait_seconds {
            let seconds = seconds.py_str()?;
            text += &format!(" (waiting for it would exceed usage.max_wait_seconds, {seconds} s)");
        }
    } else {
        text +=
            "the window has no reset left to wait for; run again once a newer reading is recorded";
    }
    if is_codex {
        text += &format!(
            " (the caps are {prefix}pause_at_percent and {prefix}weekly_pause_at_percent)"
        );
    }
    if hold.outstanding {
        text +=
            "; outstanding work (reservations of jobs not yet accounted) is part of what holds \
                 the cap";
    }
    Ok(text)
}

/// A Ctrl-C while a command paused for the usage budget. It ends with one line and no job record.
#[derive(Debug)]
pub(super) struct UsageWaitInterrupted {
    /// When the pause would have ended.
    pub(super) deadline: String,
    /// A worker ran before the pause, met the limit and changed nothing.
    pub(super) mid_job: bool,
}

impl UsageWaitInterrupted {
    pub(super) fn message(&self) -> String {
        let deadline = &self.deadline;
        if self.mid_job {
            format!(
                "interrupted while paused for the usage limit reached mid-job (the pause would \
                 have ended at {deadline}); the worker ran and changed nothing, so a new `step` or \
                 `run` repeats the step"
            )
        } else {
            format!(
                "interrupted while paused for the usage budget (the pause would have ended at \
                 {deadline}); nothing was started"
            )
        }
    }
}
