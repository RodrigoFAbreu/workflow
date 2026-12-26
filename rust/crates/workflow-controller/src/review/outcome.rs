//! What a launch leaves for its caller, also when it ends with an error.

use std::any::Any;
use std::panic::{catch_unwind, resume_unwind, AssertUnwindSafe};
use std::path::PathBuf;

use workflow_core::errors::WorkflowError;

use super::attempt::Reasoning;
use super::claude::add_figures;
use crate::pynum::Num;
use crate::value::Value;

/// The facts of a launch by name, in the order in which they came. The launch fills it in place, so
/// after an error, a Ctrl-C or a panic it holds everything that was known until then.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaunchResult {
    facts: Vec<(String, Value)>,
    /// The folder of the functional tester's sandbox. `sandbox` in the facts is its text.
    pub sandbox: Option<PathBuf>,
    /// Where the functional tester leaves its results.
    pub output_dir: Option<PathBuf>,
}

impl LaunchResult {
    pub fn get(&self, name: &str) -> Option<&Value> {
        let mut facts = self.facts.iter();
        facts.find(|(key, _)| key == name).map(|(_, value)| value)
    }

    pub fn facts(&self) -> &[(String, Value)] {
        &self.facts
    }

    /// A known name keeps its place.
    pub(crate) fn set(&mut self, name: &str, value: Value) {
        match self.facts.iter_mut().find(|(key, _)| key == name) {
            Some((_, old)) => *old = value,
            None => self.facts.push((name.to_owned(), value)),
        }
    }

    pub(crate) fn set_all<const N: usize>(&mut self, facts: [(&str, Value); N]) {
        for (name, value) in facts {
            self.set(name, value);
        }
    }

    fn set_default(&mut self, name: &str, value: Value) {
        if self.get(name).is_none() {
            self.set(name, value);
        }
    }

    pub(crate) fn is_true(&self, name: &str) -> bool {
        self.get(name).is_some_and(Value::truthy)
    }

    /// The verdicts that were obtained.
    pub(super) fn verdicts(&self) -> &[Value] {
        match self.get("verdicts") {
            Some(Value::List(verdicts)) => verdicts,
            _ => &[],
        }
    }

    pub(super) fn add_verdict(&mut self, entry: Value) {
        let mut verdicts = self.verdicts().to_vec();
        verdicts.push(entry);
        self.set("verdicts", Value::List(verdicts));
    }

    /// Changes a fact of each verdict that `is_meant` takes, by its place and its entry.
    pub(super) fn change_verdicts(
        &mut self,
        is_meant: impl Fn(usize, &Value) -> bool,
        name: &str,
        value: Value,
    ) {
        let verdicts = self.facts.iter_mut().find(|(key, _)| key == "verdicts");
        let Some((_, Value::List(verdicts))) = verdicts else {
            return;
        };
        for (place, entry) in verdicts.iter_mut().enumerate() {
            if !is_meant(place, entry) {
                continue;
            }
            if let Value::Dict(facts) = entry {
                for (_, old) in facts.iter_mut().filter(|(key, _)| key == name) {
                    *old = value.clone();
                }
            }
        }
    }

    /// Adds the cost, the tokens and the reasoning of one more run.
    pub(super) fn add_paid(
        &mut self,
        figures: Option<&Value>,
        reasoning: &Reasoning,
    ) -> Result<(), WorkflowError> {
        if figures.is_some() {
            let total = add_figures(self.get("telemetry").cloned(), figures)?;
            self.set("telemetry", total.unwrap_or(Value::None));
        }
        self.add_reasoning(reasoning, figures.is_some());
        Ok(())
    }

    /// The reasoning tokens of all runs, for the usage record only. A run without a result (`ran` is
    /// false) adds nothing. One whose result does not report them makes the sum unknown for good. A
    /// failure is kept as a fact and never raised.
    fn add_reasoning(&mut self, reasoning: &Reasoning, ran: bool) {
        match reasoning {
            Err(failed) => {
                self.set_default("usage_reasoning_failed", Value::Str(failed.text.clone()));
            }
            Ok(tokens @ (Value::Int(_) | Value::Bool(_))) => {
                let total = self.get("usage_reasoning").and_then(Num::from_value);
                let total = total.unwrap_or(Num::from(0));
                let tokens = Num::from_value(tokens).unwrap_or(Num::from(0));
                match total.add(&tokens) {
                    Ok(sum) => self.set("usage_reasoning", sum.into()),
                    Err(error) => {
                        let text = format!("{}: {}", error.class(), error.message());
                        self.set_default("usage_reasoning_failed", Value::Str(text));
                    }
                }
            }
            Ok(_) if ran => self.set("usage_reasoning_unknown", Value::Bool(true)),
            Ok(_) => {}
        }
        if self.is_true("usage_reasoning_unknown") {
            self.facts.retain(|(key, _)| key != "usage_reasoning");
        }
    }
}

/// The usage readings in the output of the runs, by window.
#[derive(Default)]
pub(super) struct Streams {
    /// The latest reading of each window.
    last: Vec<Value>,
    /// The first one, across all runs.
    first: Vec<Value>,
}

impl Streams {
    pub fn add(&mut self, last: Option<Vec<Value>>, first: Option<Vec<Value>>) {
        let same = |a: &Value, b: &Value| a.get("window") == b.get("window");
        for reading in last.into_iter().flatten() {
            match self.last.iter_mut().find(|old| same(old, &reading)) {
                Some(old) => *old = reading,
                None => self.last.push(reading),
            }
        }
        for reading in first.into_iter().flatten() {
            if !self.first.iter().any(|old| same(old, &reading)) {
                self.first.push(reading);
            }
        }
    }

    pub fn last(&self) -> Value {
        Value::List(self.last.clone())
    }

    pub fn first(&self) -> Value {
        Value::List(self.first.clone())
    }
}

enum Stop<E> {
    Error(E),
    Panic(Box<dyn Any + Send>),
}

/// The end of a launch: every step of the clean-up runs, whatever happened before it.
pub(crate) struct Settlement<E> {
    /// What the launch ended with, else the first step that failed.
    stop: Option<Stop<E>>,
}

impl<E> Settlement<E> {
    /// Runs the launch itself. A panic is held until [`Settlement::finish`].
    pub fn after(launch: impl FnOnce() -> Result<(), E>) -> Self {
        let mut settlement = Self { stop: None };
        settlement.step(launch);
        settlement
    }

    /// Whether something failed until now.
    pub fn has_failed(&self) -> bool {
        self.stop.is_some()
    }

    pub fn step(&mut self, step: impl FnOnce() -> Result<(), E>) {
        let stop = match catch_unwind(AssertUnwindSafe(step)) {
            Ok(Ok(())) => return,
            Ok(Err(error)) => Stop::Error(error),
            Err(panic) => Stop::Panic(panic),
        };
        self.stop.get_or_insert(stop);
    }

    pub fn finish(self) -> Result<(), E> {
        match self.stop {
            None => Ok(()),
            Some(Stop::Error(error)) => Err(error),
            Some(Stop::Panic(panic)) => resume_unwind(panic),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::review::UsageReadingFailed;

    fn add(result: &mut LaunchResult, tokens: Option<i64>, ran: bool) {
        result.add_reasoning(&Ok(tokens.map_or(Value::None, Value::int)), ran);
    }

    #[test]
    fn the_reasoning_of_the_runs_is_summed() {
        let mut result = LaunchResult::default();
        add(&mut result, None, false);
        assert_eq!(result, LaunchResult::default());
        add(&mut result, Some(211), true);
        add(&mut result, None, false);
        add(&mut result, Some(100), true);
        assert_eq!(result.get("usage_reasoning"), Some(&Value::int(311)));
        assert_eq!(result.facts().len(), 1);
    }

    #[test]
    fn a_result_without_reasoning_makes_the_sum_unknown() {
        for order in [
            &[Some(3), None][..],
            &[None, Some(3)],
            &[Some(3), None, Some(5)],
        ] {
            let mut result = LaunchResult::default();
            for tokens in order {
                add(&mut result, *tokens, true);
            }
            let unknown = ("usage_reasoning_unknown".to_owned(), Value::Bool(true));
            assert_eq!(result.facts(), [unknown], "{order:?}");
        }
    }

    #[test]
    fn a_reasoning_that_failed_is_a_fact_and_the_first_one_stays() {
        let mut result = LaunchResult::default();
        add(&mut result, Some(3), true);
        for text in ["RuntimeError: injected", "later"] {
            let failed = UsageReadingFailed {
                text: text.to_owned(),
            };
            result.add_reasoning(&Err(failed), true);
        }
        let text = Value::Str("RuntimeError: injected".to_owned());
        assert_eq!(result.get("usage_reasoning_failed"), Some(&text));
        assert_eq!(result.get("usage_reasoning"), Some(&Value::int(3)));
    }

    fn settle(launch: Option<&'static str>, steps: [Option<&'static str>; 2]) -> (String, usize) {
        let act = |what: Option<&'static str>| match what {
            None => Ok(()),
            Some("panic") => panic!("on purpose"),
            Some(error) => Err(error),
        };
        let mut ran = 0;
        let ended = catch_unwind(AssertUnwindSafe(|| {
            let mut settlement = Settlement::after(|| act(launch));
            for step in steps {
                settlement.step(|| {
                    ran += 1;
                    act(step)
                });
            }
            settlement.finish()
        }));
        let ended = match ended {
            Ok(Ok(())) => "ok",
            Ok(Err(error)) => error,
            Err(_) => "panic",
        };
        (ended.to_owned(), ran)
    }

    #[test]
    fn every_step_runs_and_the_first_failure_wins() {
        for (launch, steps, want) in [
            (None, [None, None], "ok"),
            (None, [Some("a"), Some("b")], "a"),
            (None, [Some("panic"), Some("b")], "panic"),
            (Some("x"), [Some("a"), None], "x"),
            (Some("x"), [Some("panic"), None], "x"),
            (Some("panic"), [Some("a"), Some("b")], "panic"),
        ] {
            assert_eq!(settle(launch, steps), (want.to_owned(), 2));
        }
    }
}
