//! The commands `resume`, with `--abandon`, and `milestone-binding`: they bring what an earlier
//! command left behind to its end, and never start a worker.

use std::path::Path;

use workflow_core::clock::SystemClock;
use workflow_core::pyfmt::os::{path_text, py_join};

use super::pinned::Pinned;
use super::{io, Invocation, Result, EXIT_INTERRUPTED, EXIT_OK, EXIT_WORKER_ACTIVE};
use crate::job::{
    self, text_of, Processes, Resuming, Supervising, RESUME_HELD_OUTCOMES, STATUS_INTERRUPTED,
};
use crate::managed_repo;
use crate::milestone_branch::{ABANDON, NEW_PR};
use crate::observe::Clock;
use crate::pynum::Num;
use crate::telemetry::item;
use crate::value::{DumpOptions, Value};

/// The mark of a record that this call ended. It is in no record on disk.
const RECONCILED: &str = "reconciled_this_call";

/// `record.get(key, "<unknown>")`
fn known(record: &Value, key: &str) -> Result<String> {
    Ok(match record.get(key) {
        None => "<unknown>".to_owned(),
        Some(value) => value.py_str()?,
    })
}

/// `_abandon_summary`
fn abandon_summary(record: &Value, runtime_root: &Path) -> Result<String> {
    let nothing = Value::Dict(Vec::new());
    let facts = record.get("reconciliation_evidence");
    let facts = facts.filter(|facts| facts.truthy()).unwrap_or(&nothing);
    let head = format!(
        "{}: {} ({}",
        known(record, "job_id")?,
        text_of(record, "status")?,
        text_of(facts, "code")?
    );
    if let Some(original) = facts.get("original") {
        let original = py_join(runtime_root, Path::new(&original.py_str()?));
        return Ok(format!(
            "{head}) -- the file was not a job record this Controller can read, so its target \
             could not be read and it was abandoned for every target; its original bytes are at {}",
            path_text(&original)
        ));
    }
    let mut line = format!(
        "{head}; was {}; validity={})",
        text_of(facts, "abandoned_status")?,
        text_of(facts, "validity")?
    );
    if let Some(liveness @ Value::Dict(_)) = record.get("worker_liveness") {
        let is_acknowledged = liveness.get("acknowledged").is_some_and(Value::truthy);
        line.push_str(&format!(
            "; recorded worker liveness: {}{}",
            text_of(liveness, "verdict")?,
            if is_acknowledged {
                " (acknowledged)"
            } else {
                ""
            }
        ));
    }
    Ok(line)
}

/// Whether this call ended the record without a result.
fn is_interrupted_now(record: &Value) -> bool {
    record.get("status") == Some(&Value::Str(STATUS_INTERRUPTED.to_owned()))
        && record.get(RECONCILED).is_some_and(Value::truthy)
}

/// Whether the record was left as it is, because something of its job runs or may run.
fn is_held(record: &Value) -> Result<bool> {
    let Some(mark) = record.get("resume_marked").filter(|mark| mark.truthy()) else {
        return Ok(false);
    };
    let outcome = job::get(mark, "outcome")?;
    Ok(matches!(outcome, Value::Str(outcome) if RESUME_HELD_OUTCOMES.contains(&outcome.as_str())))
}

impl Invocation<'_> {
    /// `cmd_resume`
    pub(super) fn resume(&mut self, pinned: &Pinned) -> Result<u8> {
        let abandoned = self.args.path("abandon");
        // Only a plain `resume` takes an installation that has changed, to end the jobs of the old
        // one.
        let target = if abandoned.is_some() {
            self.inspect_target()?
        } else {
            let repo = self.args.path("repo").unwrap_or_default();
            let manager = self.args.path("workflow_manager");
            let manager = manager.as_deref().map(Path::as_os_str);
            managed_repo::inspect_for_resume(&repo, manager, self.interrupts)?
        };
        let drain = self.effective().get("worker.drain_detach_seconds");
        let resuming = Resuming {
            on: Supervising {
                runtime_root: pinned.runtime_root,
                root: &target.root,
                generation: pinned.identity.generation.as_ref(),
                processes: &Processes::system(),
                drain_detach_seconds: drain.and_then(Num::from_value),
                clock: &SystemClock,
                now: job::usage_now,
                interrupts: self.interrupts,
            },
            drift: target.drift.as_ref(),
        };
        if let Some(id) = abandoned {
            let acknowledged = self.args.flag("acknowledge_unverifiable_worker");
            let record = resuming.abandon(id.as_os_str(), acknowledged)?;
            if self.args.flag("json") {
                self.out.json(&record, &DumpOptions::DEFAULT)?;
            } else {
                let line = abandon_summary(&record, pinned.runtime_root)?;
                self.out.line(&line);
            }
            return Ok(EXIT_OK);
        }
        let records = resuming.resume()?;
        self.print_resumed(&records, &target.root)?;
        self.resumed_status(&records, pinned.runtime_root, &target.root)
    }

    fn print_resumed(&mut self, records: &[Value], root: &Path) -> Result<()> {
        if self.args.flag("json") {
            let as_on_disk = |record: &Value| match record {
                Value::Dict(fields) => {
                    let kept = fields.iter().filter(|(key, _)| key != RECONCILED);
                    Value::Dict(kept.cloned().collect())
                }
                other => other.clone(),
            };
            let shown = Value::List(records.iter().map(as_on_disk).collect());
            self.out.json(&shown, &DumpOptions::DEFAULT)?;
            return Ok(());
        }
        if records.is_empty() {
            self.out
                .line(&format!("no job records for {}", path_text(root)));
        }
        for record in records {
            let mut line = format!("{}: {}", known(record, "job_id")?, known(record, "status")?);
            if let Some(mark) = record.get("resume_marked").filter(|m| **m != Value::None) {
                line.push_str(&format!(
                    " (resume_marked={}: {})",
                    item(mark, "outcome")?.py_str()?,
                    item(mark, "reason")?.py_str()?
                ));
            }
            self.out.line(&line);
        }
        Ok(())
    }

    /// The exit code: something still runs, else a job ended without a result just now. A job that
    /// ended so in an earlier call does not count.
    fn resumed_status(&self, records: &[Value], runtime_root: &Path, root: &Path) -> Result<u8> {
        for record in records.iter().filter(|record| is_interrupted_now(record)) {
            let limit = record.get("usage_limit").unwrap_or(&Value::None);
            if !job::usage_limit_valid(limit) {
                continue;
            }
            io::error_line(&format!(
                "workflow-controller: job {} reached the usage limit and changed nothing; the \
                 reset is at {}; a new `step` or `run` repeats it",
                text_of(record, "job_id")?,
                Clock::system().epoch_text(item(limit, "resets_at")?)?
            ));
        }
        for record in records {
            if is_held(record)? {
                let command = job::follow_command(runtime_root, root);
                io::error_line(&format!("follow it: {command}"));
                return Ok(EXIT_WORKER_ACTIVE);
            }
        }
        Ok(if records.iter().any(is_interrupted_now) {
            EXIT_INTERRUPTED
        } else {
            EXIT_OK
        })
    }

    /// `cmd_milestone_binding`
    pub(super) fn milestone_binding(&mut self, pinned: &Pinned) -> Result<u8> {
        let target = self.inspect_target()?;
        let disposition = if self.args.flag("new_pr") {
            NEW_PR
        } else {
            ABANDON
        };
        let id = self.args.text("work_item").unwrap_or_default();
        let root = pinned.runtime_root;
        let on = Supervising {
            runtime_root: root,
            root: &target.root,
            generation: pinned.identity.generation.as_ref(),
            processes: &Processes::system(),
            drain_detach_seconds: None,
            clock: &SystemClock,
            now: job::usage_now,
            interrupts: self.interrupts,
        };
        let record = job::acknowledge_milestone_binding(&on, id, disposition)?;
        if self.args.flag("json") {
            self.out.json(&record, &DumpOptions::DEFAULT)?;
        } else {
            self.out.line(&format!(
                "milestone-binding --{disposition}: the {} binding of {} is now {}",
                item(&record, "branch")?.py_str()?,
                item(&record, "work_item_id")?.py_str()?,
                item(&record, "state")?.py_str()?
            ));
        }
        Ok(EXIT_OK)
    }
}
