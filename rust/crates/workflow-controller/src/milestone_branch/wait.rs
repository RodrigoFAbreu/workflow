//! The bounded wait of `run`: a gate that clears by itself is looked at again until its time is up.

use std::time::Instant;

use workflow_core::clock::{format_utc_stamp, parse_utc_stamp};
use workflow_core::errors::is_a;

use super::*;

/// Ctrl-C during a wait. Nothing else is written, and the next step goes on from the record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WaitInterrupted {
    /// The gate that was waited for.
    pub code: String,
    /// When the wait would have ended.
    pub deadline: String,
}

impl WaitInterrupted {
    pub fn message(&self) -> String {
        format!(
            "interrupted while waiting at {} (the wait would have ended at {}); the next step \
             continues from the binding's last state",
            self.code, self.deadline
        )
    }
}

/// What ends a wait without an outcome.
#[derive(Clone, Debug)]
pub enum WaitError {
    Interrupted(WaitInterrupted),
    Raised(BranchError),
}

impl From<BranchError> for WaitError {
    fn from(error: BranchError) -> Self {
        WaitError::Raised(error)
    }
}

/// A Ctrl-C as an error, for a sleep or a look that ends on one.
pub fn keyboard_interrupt() -> BranchError {
    raised("KeyboardInterrupt", "")
}

fn is_interrupt(error: &BranchError) -> bool {
    matches!(error, GitRepoError::Raised(error)
        if is_a(error.class_name(), "KeyboardInterrupt"))
}

/// Takes a gate code and the end of the wait.
pub type OnWait<'a> = dyn Fn(&str, &str) + 'a;

/// How a wait passes its time.
pub struct Wait<'a> {
    /// The longest wait from the first waitable outcome on; 0 does not wait.
    pub wait_seconds: u64,
    pub poll_seconds: u64,
    /// The time, as [`utc_now`] writes it.
    pub clock: &'a dyn Fn() -> String,
    /// Called once per gate code, before its first sleep.
    pub on_wait: &'a OnWait<'a>,
    /// Sleeps for some seconds. A [`keyboard_interrupt`] ends the wait.
    pub sleep: &'a dyn Fn(f64) -> Res<()>,
    /// Seconds that never go back.
    pub monotonic: &'a dyn Fn() -> f64,
}

/// While `code` finds an outcome waitable, sleeps and takes `again()`, for at most
/// [`Wait::wait_seconds`] in all, whatever codes follow each other. Gives the last outcome.
pub fn poll_waitable<T>(
    outcome: T,
    mut again: impl FnMut() -> Res<T>,
    code: impl Fn(&T) -> Option<String>,
    wait: &Wait,
) -> Result<T, WaitError> {
    let mut outcome = outcome;
    let limit = wait.wait_seconds as f64;
    let mut begun: Option<(f64, String)> = None;
    let mut announced: Vec<String> = Vec::new();
    while let Some(code) = code(&outcome).filter(|_| wait.wait_seconds > 0) {
        let now = (wait.monotonic)();
        let (started, deadline) = match &begun {
            Some(begun) => begun,
            None => begun.insert((now, deadline(&(wait.clock)(), wait.wait_seconds)?)),
        };
        let remaining = limit - (now - started);
        if remaining <= 0.0 {
            break;
        }
        if !announced.contains(&code) {
            (wait.on_wait)(&code, deadline);
            announced.push(code.clone());
        }
        let pause = remaining.min(wait.poll_seconds as f64);
        match (wait.sleep)(pause).and_then(|()| again()) {
            Ok(next) => outcome = next,
            Err(error) if is_interrupt(&error) => {
                let deadline = deadline.clone();
                return Err(WaitError::Interrupted(WaitInterrupted { code, deadline }));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(outcome)
}

fn deadline(now: &str, wait_seconds: u64) -> Res<String> {
    let begun = parse_utc_stamp(now).ok_or_else(|| {
        let message = format!("time data '{now}' does not match format '%Y-%m-%dT%H:%M:%SZ'");
        raised("ValueError", message)
    })?;
    let seconds = i64::try_from(wait_seconds).unwrap_or(i64::MAX);
    Ok(format_utc_stamp(begun.saturating_add(seconds)))
}

/// The seams of [`waiting_preflight`]; `None` is the real one.
#[derive(Default)]
pub struct WaitSeams<'a> {
    pub on_wait: Option<&'a OnWait<'a>>,
    pub sleep: Option<&'a dyn Fn(f64) -> Res<()>>,
    pub monotonic: Option<&'a dyn Fn() -> f64>,
}

/// [`repository_preflight`], looked at again while it gives a waitable gate, within the wait of
/// `ctx`.
pub fn waiting_preflight(
    ctx: &Context,
    requested: Option<&str>,
    seams: &WaitSeams,
) -> Result<Outcome, WaitError> {
    let look = || repository_preflight(ctx, requested);
    let start = Instant::now();
    let quiet = |_: &str, _: &str| {};
    let sleep = |seconds| {
        (ctx.sleep)(seconds);
        Ok(())
    };
    let monotonic = || start.elapsed().as_secs_f64();
    let wait = Wait {
        wait_seconds: ctx.wait_seconds,
        poll_seconds: ctx.poll_seconds,
        clock: &*ctx.clock,
        on_wait: seams.on_wait.unwrap_or(&quiet),
        sleep: seams.sleep.unwrap_or(&sleep),
        monotonic: seams.monotonic.unwrap_or(&monotonic),
    };
    let code = |outcome: &Outcome| match outcome {
        Outcome::Gate(gate) if gate.waitable => Some(gate.code.to_owned()),
        _ => None,
    };
    poll_waitable(look()?, look, code, &wait)
}
