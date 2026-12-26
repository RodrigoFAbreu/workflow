//! One invocation of a reviewer and what it left.

use std::path::Path;
use std::time::Duration;

use workflow_platform::process::Interrupts;

use super::{JobLayout, Result, ReviewError, RunResult};
use crate::gitrepo::Environment;
use crate::value::Value;

/// Gives the configuration that the harness composes, in place of its own command.
pub type Compose<'a> = &'a dyn Fn(&Environment) -> Result<Value>;

/// What an attempt runs with, whichever harness runs it.
#[derive(Clone, Copy)]
pub struct AttemptContext<'a> {
    pub layout: &'a JobLayout,
    pub binary: &'a Path,
    pub env: &'a Environment,
    pub model: &'a str,
    pub effort: &'a str,
    pub timeout: Duration,
    pub system_dir: &'a Path,
    pub compose: Option<Compose<'a>>,
    pub interrupts: &'a Interrupts,
}

/// A reading for the usage record that raised: its exception, for the job's record. It never fails
/// a review.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsageReadingFailed {
    pub text: String,
}

/// The reasoning tokens of a run; `Value::None` when there are none.
pub type Reasoning = Result<Value, UsageReadingFailed>;

/// How an invocation of a harness ended.
#[derive(Clone, Debug)]
pub struct Attempt {
    pub run: RunResult,
    /// Empty when there is none.
    pub verdict: String,
    /// The harness's own record states a usage limit.
    pub limit_error: bool,
    pub limit_detail: Option<String>,
    /// The sessions of sub-agents.
    pub subagents: Vec<Value>,
    /// The usage readings in its output; `None` when they are in its home.
    pub readings: Option<Vec<Value>>,
    pub failure: Option<String>,
    pub first_readings: Option<Vec<Value>>,
    pub figures: Option<Value>,
    /// For the usage record only.
    pub reasoning: Reasoning,
}

/// Why an attempt has no outcome.
#[derive(Clone, Debug)]
pub struct AttemptError {
    pub error: ReviewError,
    /// Of a refusal after the run, which was paid for.
    pub paid: Option<Box<PaidRun>>,
}

#[derive(Clone, Debug)]
pub struct PaidRun {
    pub figures: Option<Value>,
    pub reasoning: Reasoning,
}

impl<E: Into<ReviewError>> From<E> for AttemptError {
    fn from(error: E) -> Self {
        Self {
            error: error.into(),
            paid: None,
        }
    }
}
