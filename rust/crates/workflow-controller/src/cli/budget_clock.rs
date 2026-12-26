//! The time of the usage budget, which decides when a hold ends and how long a command waits for it.

use std::time::Duration;

use workflow_platform::process::{Interrupted, Interrupts};

use crate::job::usage_now;

/// The clock of the usage budget. Only the program for the parity cases has another than
/// [`SystemBudgetClock`].
pub trait BudgetClock {
    /// Seconds since 1970.
    fn now(&self) -> f64;

    /// Waits, or ends early with a Ctrl-C.
    fn pause(&self, seconds: f64, interrupts: &Interrupts) -> Result<(), Interrupted>;
}

pub struct SystemBudgetClock;

impl BudgetClock for SystemBudgetClock {
    fn now(&self) -> f64 {
        usage_now()
    }

    fn pause(&self, seconds: f64, interrupts: &Interrupts) -> Result<(), Interrupted> {
        interrupts.sleep(Duration::try_from_secs_f64(seconds).unwrap_or_default())
    }
}
