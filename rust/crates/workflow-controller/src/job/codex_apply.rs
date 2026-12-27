//! A job of Codex whose changes are carried back: the two apply roles and the implementer's last review.
//!
//! What the clone needs besides its commit is found out before the first act. Then the record says from
//! which commit the clone is made, and keeps the `codex_carry` block at each stage from there on.
//! `carry_end` carries the changes back and judges the job.

use super::codex_job::{codex_stream_end, end_failed, run_codex_worker};
use super::launch::{write_completed, JobLaunch, Launched};
use super::record::{now, set};
use super::step::Result;
use super::{
    carry_failure_fields, carry_progress, carry_resolution, check_self_review_tree, clone_path,
    complete_carry, dict, read_job_record, settle_worker_dir, string, text_of,
    tracked_changes_baseline, CarryFailure, CarryRefusal, RunRecord, SelfReviewRefused, StepError,
    UsageTicker, CODEX_LANDING_REFUSED_CODE, STATUS_FAILED, TERMINAL_STATUSES,
};
use crate::codex_carry::{
    commit_pending, compute, mark_worker_ran, start_block, verified_sources, CarrySet,
};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::protocol::Digests;
use crate::review_recorder::Stage;
use crate::routing::MILESTONE_IMPLEMENT_SELF_REVIEW;
use crate::runtime;
use crate::value::Value;
use crate::worker_stream::SUCCESS;

impl From<SelfReviewRefused> for StepError {
    fn from(error: SelfReviewRefused) -> Self {
        match error {
            SelfReviewRefused::Claims(error) => error.into(),
            SelfReviewRefused::Tree(error) => error.into(),
        }
    }
}

/// Runs the worker of an apply role and brings the job to its end.
///
/// A refusal before the start ends the job as one that never started, and is no error of the step.
pub(super) fn run_codex_apply(
    job: &JobLaunch<'_>,
    mut record: Value,
    ticker: Option<UsageTicker>,
    mut run: Option<&mut RunRecord<'_>>,
) -> Result<Launched> {
    let digests = super::carry_end::script_digests(&record)?;
    let head = job.decided.pre_state.target_head.as_deref();
    let head = head.unwrap_or("None");
    let (carried, base) = match carry_base(job, &record, head, &digests) {
        Ok(found) => found,
        Err(error) if error.evidence().is_some() => {
            job.end_refused(&mut record, &error, None, run)?;
            return Ok(Launched::without_readings(record));
        }
        Err(error) => return Err(error),
    };
    let mut block = start_block(&carried, head, &base);
    let interrupts = job.step.plan.interrupts;
    let mut before = job.decided.pre_state.clone();
    before.target_head = Some(base.clone());
    before.tracked_changes = tracked_changes_baseline(&job.step.plan.repo.root, interrupts)?;
    let fields = vec![
        ("pre_state", before.to_record()),
        ("codex_carry", block.clone()),
    ];
    let details = dict(vec![
        ("base", string(base.as_str())),
        ("pre_step_head", string(head)),
    ]);
    let site = job.site();
    let launched = record.clone();
    site.write(&mut record, fields, "codex_carry_preparing", &details)?;

    let work = Work {
        job,
        launched: &launched,
        set: &carried,
        base: &base,
        digests: &digests,
    };
    let done = work.carry_out(&mut record, &mut block, ticker, run.as_deref_mut());
    if let Err(error) = &done {
        if !error.is_interrupt() {
            work.end_failed(&mut record, &block, error, run);
        }
    }
    done
}

/// The paths to carry, and the commit to clone. The pending feedback of an implementation is committed
/// here.
fn carry_base(
    job: &JobLaunch<'_>,
    record: &Value,
    head: &str,
    digests: &Digests,
) -> Result<(CarrySet, String)> {
    let plan = &job.step.plan;
    let (root, interrupts) = (plan.repo.root.as_path(), plan.interrupts);
    let item = &text_of(record, "work_item_id")?;
    let role = job.route.role.as_str();
    let sources = verified_sources(root)?;
    let set = compute(root, item, role, sources.as_ref())?;
    let base = if role == MILESTONE_IMPLEMENT_SELF_REVIEW {
        let layout = WorkerLayout::new(plan.runtime_root, job.job_id);
        let runner = job.step.host.claims_runner(&layout.base());
        check_self_review_tree(root, &layout, head, item, &runner, interrupts)?;
        head.to_owned()
    } else if set.stage == Stage::Implementation {
        commit_pending(root, item, head, Some(digests), interrupts)?
    } else {
        head.to_owned()
    };
    Ok((set, base))
}

struct Work<'a, 'j> {
    job: &'a JobLaunch<'j>,
    /// The record before the carry began.
    launched: &'a Value,
    set: &'a CarrySet,
    base: &'a str,
    digests: &'a Digests,
}

impl Work<'_, '_> {
    /// `record` changes with each part of the work that is done; after an error it can be older than the
    /// one on disk.
    fn carry_out(
        &self,
        record: &mut Value,
        block: &mut Value,
        ticker: Option<UsageTicker>,
        mut run: Option<&mut RunRecord<'_>>,
    ) -> Result<Launched> {
        let (job, site) = (self.job, &self.job.site());
        let (runtime_root, clock) = (site.runtime_root, site.clock);
        let mut held = record.clone();
        let carry = Some((self.set, &mut *block));
        let (launched, reborrowed) = (self.launched, run.as_deref_mut());
        let ran = run_codex_worker(
            job, launched, &mut held, self.base, carry, ticker, reborrowed,
        );
        let result = match ran {
            Ok(result) => result,
            // The job has its end, which says why.
            Err(error) if error.evidence().is_some() => match self.on_disk() {
                Some(ended) if ended.get("status") == Some(&string(STATUS_FAILED)) => {
                    return Ok(Launched::without_readings(ended));
                }
                _ => return Err(error),
            },
            Err(error) => return Err(error),
        };
        *record = held;
        // The next write has it.
        mark_worker_ran(block, &mut |_| Ok(()))?;
        let completed_at = now(clock);
        let mut next = record.clone();
        let (first, last) = codex_stream_end(&mut next, job.route, &result)?;
        set(&mut next, "codex_carry", block.clone());
        write_completed(job, record, next, &result, completed_at)?;

        let is_success = result.outcome == SUCCESS;
        if is_success {
            let mut held = record.clone();
            match complete_carry(site, &mut held, self.set, self.digests) {
                Ok(()) => *record = held,
                Err(CarryFailure::Job(error)) => return Err(error.into()),
                Err(CarryFailure::Refused(refusal)) => {
                    self.end_refused(record, held, &refusal, run)?;
                    return Ok(Launched {
                        record: record.clone(),
                        first,
                        last,
                    });
                }
            }
        }
        settle_worker_dir(runtime_root, job.job_id, !is_success);
        let outcome = &string(result.outcome);
        let fields = carry_resolution(site, record, outcome, &runtime::random_hex)?;
        job.end(record, fields, true, run)?;
        Ok(Launched {
            record: record.clone(),
            first,
            last,
        })
    }

    /// Ends a job whose changes were not taken, or not all of them. The clone is kept and named. `held` is
    /// the record as the carry left it.
    fn end_refused(
        &self,
        record: &mut Value,
        mut held: Value,
        refusal: &CarryRefusal,
        run: Option<&mut RunRecord<'_>>,
    ) -> super::Result<()> {
        let site = &self.job.site();
        let fields = carry_failure_fields(&held, site, refusal)?;
        settle_worker_dir(site.runtime_root, self.job.job_id, true);
        for (key, value) in fields {
            set(&mut held, &key, value);
        }
        set(&mut held, "updated_at", now(site.clock));
        super::name_kept_clone(&mut held, site.runtime_root, None)?;
        let cause = match refusal {
            CarryRefusal::Carry(error) => error.cause.name(),
            CarryRefusal::Landing(_) => CODEX_LANDING_REFUSED_CODE,
        };
        let details = dict(vec![("error", string(cause))]);
        let event = super::final_event(STATUS_FAILED);
        let (root, id) = (site.runtime_root, self.job.job_id);
        super::persist(root, id, &mut held, &event, &details, site.clock)?;
        *record = held;
        super::own_job::tell_end(id, STATUS_FAILED, record, run);
        Ok(())
    }

    fn on_disk(&self) -> Option<Value> {
        let name = format!("jobs/{}.json", self.job.job_id);
        read_job_record(&self.job.step.plan.runtime_root.join(name))
    }

    /// Ends the job over an error, unless it has its end already.
    fn end_failed(
        &self,
        record: &mut Value,
        block: &Value,
        error: &StepError,
        run: Option<&mut RunRecord<'_>>,
    ) {
        let on_disk = self.on_disk();
        let status = on_disk.as_ref().unwrap_or(record).get("status");
        let is_terminal = |ended: &str| status == Some(&string(ended));
        if TERMINAL_STATUSES.into_iter().any(is_terminal) {
            return;
        }
        let plan = &self.job.step.plan;
        let carried = record.get("codex_carry").filter(|block| block.truthy());
        let progress = carry_progress(carried.unwrap_or(block), &plan.repo.root);
        let mut evidence = dict(vec![
            ("code", string(error.class())),
            ("message", string(error.message())),
            ("codex_carry", progress),
        ]);
        // The first error is the one to report.
        let _ = clone_path(record, plan.runtime_root).and_then(|clone| {
            if let Some(clone) = clone {
                set(&mut evidence, "clone", string(clone));
            }
            end_failed(self.job, record, evidence, error, run)
        });
    }
}
