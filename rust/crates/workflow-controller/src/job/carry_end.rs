//! The end of a job of Codex whose changes are carried back into the managed repository: the two apply
//! roles and the implementer's last review.
//!
//! [`complete_carry`] checks everything that the worker left, lands its commits, and only then writes its
//! other files; the record is written before and after each. [`carry_resolution`] judges the job and runs
//! the generator of the review bundle where the judgement asks for it. [`reconcile_codex_carry`] does both
//! for a job that lost its Controller: what is done already is found in the record, in the managed branch
//! and in the files, and is not done again. Only the generator is run a second time, from its first check.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupts;

use super::carry_gate::{
    carry_stop, field, gate_fields, generator_stage, generator_stop, lands_commits, refused_block,
    text_of, unpacked, NotMade,
};
use super::carry_judgement::{judge_carry, Judged, Judgement};
use super::codex_clone::{
    clone_path, end_group, job_id, landing_refusal_evidence, name_kept_clone, settle_credentials,
    settle_worker_dir, JobProcesses,
};
use super::codex_landing::{end_landing_ref, land, set_landing, worker_block, Recovered, Site};
use super::record::{now, persist, reconciled_details, set};
use super::resolution::{dict_of, failure_evidence, required};
use super::{current_head, dict, get, string, strings, Fields, JobError, Result, RuntimeRoots};
use super::{STATUS_COMPLETED, STATUS_FAILED};
use crate::checkpoint_claims::{self, ClaimsError, ManagedStateRefused};
use crate::codex_carry::{
    compute, not_written, recover, verified_sources, CarryError, CarrySet, CarryStop, ROLES,
    STATE_PATH,
};
use crate::codex_worker_landing::{recover_with, Outcome};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::codex_worker_tree::{self, check_managed, TreeError};
use crate::errors::ControllerError;
use crate::generator_run::{self, check_landing, check_tree, Generation, GeneratorError, Landed};
use crate::gitrepo::Runner;
use crate::harness;
use crate::protocol::Digests;
use crate::review::ReviewError;
use crate::review_recorder::Stage;
use crate::routing::ResolvedRoute;
use crate::runtime::Raised;
use crate::target_state;
use crate::value::Value;
use crate::worker_stream::SUCCESS;
use crate::workflow_contract::set as set_field;

/// The `code` of the evidence of a refused carry.
pub const CODEX_CARRY_REFUSED_CODE: &str = "CodexCarryRefused";

/// Gives that many random bytes in hexadecimal digits: [`crate::runtime::random_hex`], but for a test.
pub type Random<'a> = &'a dyn Fn(usize) -> Result<String, WorkflowError>;

/// Whether a job on this route carries its changes back. An unknown harness is refused.
pub fn is_codex_apply_route(route: &ResolvedRoute) -> Result<bool, ControllerError> {
    Ok(ROLES.iter().any(|(role, _)| *role == route.role)
        && harness::get(&route.harness)?.name == harness::CODEX.name)
}

/// Why nothing more is carried back. The clone is kept.
#[derive(Clone, Debug)]
pub enum CarryRefusal {
    Carry(CarryError),
    /// The final `landing` block of commits that did not land.
    Landing(Value),
}

/// What [`complete_carry`] raises.
#[derive(Clone, Debug)]
pub enum CarryFailure {
    /// The job ends with [`carry_failure_fields`].
    Refused(CarryRefusal),
    Job(JobError),
}

impl From<CarryStop> for CarryFailure {
    fn from(stop: CarryStop) -> Self {
        match stop {
            CarryStop::Refused(error) => CarryFailure::Refused(CarryRefusal::Carry(error)),
            stop => CarryFailure::Job(carry_stop(stop)),
        }
    }
}

impl From<JobError> for CarryFailure {
    fn from(error: JobError) -> Self {
        CarryFailure::Job(error)
    }
}

/// An error of a job as the error of another module, which has its own case for a Ctrl-C.
fn raised<E>(error: JobError, wrap: impl FnOnce(Raised) -> E, interrupted: E) -> E {
    match error {
        JobError::Refused(error) => wrap(Raised::Refusal(error)),
        JobError::Raised(error) => wrap(Raised::Exception(error)),
        JobError::Interrupted => interrupted,
    }
}

/// How far a carry came: its stage, and the members that the managed repository does not hold yet; null
/// when that cannot be told.
pub fn carry_progress(block: &Value, root: &Path) -> Value {
    let missing = not_written(block, root).ok();
    let missing = missing.map(|missing| strings(missing.iter().map(String::as_str)));
    dict(vec![
        ("stage", block.get("stage").cloned().unwrap_or(Value::None)),
        ("not_written", missing.unwrap_or(Value::None)),
    ])
}

/// Whether the worker of the job started: only then may its clone hold work.
pub fn carry_worker_ran(record: &Value) -> Result<bool> {
    let has_process = matches!(record.get("worker_process"), Some(Value::Dict(_)));
    Ok(match get(required(record, "codex_carry")?, "stage")? {
        Value::Str(stage) => match stage.as_str() {
            "worker_ran" | "out" | "done" => true,
            "carried_in" => has_process,
            _ => false,
        },
        _ => false,
    })
}

/// The paths that the job of a record carries, from the managed repository as it is now.
pub fn carry_set_of(record: &Value, root: &Path) -> Result<CarrySet, CarryFailure> {
    let work_item_id = text_of(record, "work_item_id")?;
    let role = text_of(required(record, "codex_carry")?, "role")?;
    let sources = verified_sources(root)?;
    Ok(compute(root, &work_item_id, &role, sources.as_ref())?)
}

/// The digests of the Workflow's scripts that the job was decided under.
pub(super) fn script_digests(record: &Value) -> Result<Digests> {
    let protocol = get(record, "protocol")?;
    if !protocol.truthy() {
        return Ok(Digests::new());
    }
    let digests = match get(protocol, "script_sha256")? {
        digests if digests.truthy() => dict_of(digests)?,
        _ => Vec::new(),
    };
    let mut known = Digests::new();
    for (key, digest) in digests {
        // A script that was absent has null. Anything else but a text is the digest of no script.
        if !matches!(digest, Value::None) {
            known.insert(key, digest.py_str().map_err(JobError::Raised)?);
        }
    }
    Ok(known)
}

/// Carries the changes of a worker that has ended out of its clone: every check, then the landing of its
/// commits, then the writes. `record` ends with its carry at `done`. The clone is left to the caller.
///
/// After a refusal `record` is as the last write left it, for the write of the job's end. After any other
/// error it is as it was before: what is on disk may be newer.
pub fn complete_carry(
    site: &Site,
    record: &mut Value,
    set: &CarrySet,
    digests: &Digests,
) -> Result<(), CarryFailure> {
    let id = job_id(record)?;
    let layout = WorkerLayout::new(site.runtime_root, &id);
    let mut block = required(record, "codex_carry")?.clone();
    let held = RefCell::new(record.clone());
    let mut persist = |block: &Value| {
        let stage = block.get("stage").unwrap_or(&Value::None).py_str();
        let event = format!("codex_carry_{}", stage.map_err(Raised::Exception)?);
        let fields = vec![("codex_carry", block.clone())];
        let written = site.write(&mut held.borrow_mut(), fields, &event, &Value::None);
        written.map_err(|error| raised(error, ReviewError::Raised, ReviewError::Interrupted))
    };
    let land = || match set.stage {
        Stage::Implementation => land_carried(site, &mut held.borrow_mut(), &id),
        Stage::Plan => Ok(()),
    };
    let done = recover(
        site.managed_root,
        &layout,
        set,
        &mut block,
        true,
        &mut persist,
        Some(digests),
        land,
        site.interrupts,
    );
    if !matches!(done, Err(CarryFailure::Job(_))) {
        *record = held.into_inner();
    }
    done.map(|_| ())
}

/// Lands the commits of the clone and writes how it went, before any file is written. A landing that the
/// record holds already is not begun again: what it did is found out.
fn land_carried(site: &Site, record: &mut Value, id: &str) -> Result<(), CarryFailure> {
    let worker = get(record, "codex_worker")?;
    let is_new = !worker.truthy() || matches!(get(worker, "landing")?, Value::None);
    let (block, event) = if is_new {
        let landing = land(site, record, false)?;
        let event = match landing.outcome {
            Outcome::Refused(_) => {
                let refusal = CarryRefusal::Landing(landing.to_value(true));
                return Err(CarryFailure::Refused(refusal));
            }
            Outcome::Landed => "codex_landed",
            _ => "codex_nothing_to_land",
        };
        (landing.to_value(false), event)
    } else {
        let found = recover_with(site.managed_root, record, site.runners, site.interrupts);
        let found = found.map_err(JobError::from)?;
        let block = end_landing_ref(site, &found, id)?;
        if found.cause.is_some() {
            return Err(CarryFailure::Refused(CarryRefusal::Landing(block)));
        }
        (block, "codex_landed")
    };
    let count = match block.get("commits") {
        Some(Value::List(commits)) => commits.len(),
        _ => 0,
    };
    let details = dict(vec![("commits", Value::Int(count.to_string()))]);
    let fields = vec![("codex_worker", worker_block(record, block))];
    Ok(site.write(record, fields, event, &details)?)
}

/// The fields of a job that ends with a refusal. `record` is as [`complete_carry`] left it.
pub fn carry_failure_fields(record: &Value, site: &Site, refusal: &CarryRefusal) -> Result<Fields> {
    let mut fields = vec![];
    let evidence = match refusal {
        CarryRefusal::Landing(block) => {
            let clone = clone_path(record, site.runtime_root)?;
            let evidence = landing_refusal_evidence(block, clone.as_deref())?;
            let mut worker = unpacked(required(record, "codex_worker")?)?;
            set_field(&mut worker, "landing", block.clone());
            fields.push(("codex_worker", Value::Dict(worker)));
            evidence
        }
        CarryRefusal::Carry(error) => {
            let mut progress = carry_progress(required(record, "codex_carry")?, site.managed_root);
            // A refused state file was not carried out, also when the carry had not planned it yet.
            let paths = error.evidence.iter().find(|(key, _)| key == "paths");
            let state = string(STATE_PATH);
            let is_refused =
                matches!(paths, Some((_, Value::List(paths))) if paths.contains(&state));
            if let (true, Some(Value::List(missing))) = (is_refused, progress.get("not_written")) {
                let missing = missing.iter().filter_map(|path| match path {
                    Value::Str(path) => Some(path.as_str()),
                    _ => None,
                });
                let missing: BTreeSet<&str> = missing.chain([STATE_PATH]).collect();
                let missing = strings(missing);
                set(&mut progress, "not_written", missing);
            }
            dict(vec![
                ("code", string(CODEX_CARRY_REFUSED_CODE)),
                ("cause", string(error.cause.name())),
                ("message", string(error.message.as_str())),
                ("evidence", Value::Dict(error.evidence.clone())),
                ("codex_carry", progress),
            ])
        }
    };
    fields.extend([
        ("status", string(STATUS_FAILED)),
        ("transition_verified", Value::Bool(false)),
        ("reconciliation_evidence", evidence),
    ]);
    Ok(crate::runtime::evidence(fields))
}

/// What the end of a carried job writes into its record: [`judge_carry`], and where it asks for that, the
/// run of the generator and what the Workflow says then.
pub fn carry_resolution(
    site: &Site,
    record: &Value,
    worker_outcome: &Value,
    random: Random,
) -> Result<Fields> {
    match judge(site, record, worker_outcome, Judged::CarriedBack)? {
        Judgement::Ending(fields) => Ok(fields),
        Judgement::Regenerate(fields) => regenerate(site, record, fields, worker_outcome, random),
    }
}

fn judge(site: &Site, record: &Value, outcome: &Value, when: Judged) -> Result<Judgement> {
    let roots = RuntimeRoots {
        read: site.runtime_root,
        write: site.runtime_root,
    };
    judge_carry(
        record,
        site.managed_root,
        roots,
        outcome,
        when,
        site.interrupts,
    )
}

/// The commit that the work item started from, for the generator, or why there is none. The state file may
/// have anything there.
fn base_commit(root: &Path, work_item_id: &str) -> Result<std::result::Result<Value, String>> {
    let read = || -> Result<Value> {
        let snapshot = target_state::read(root)?;
        let item = target_state::select_work_item(&snapshot, Some(work_item_id))?;
        Ok(item.map_or(Value::None, |item| item.base_commit.clone()))
    };
    match read() {
        Ok(base) if base.truthy() => Ok(Ok(base)),
        Ok(_) => Ok(Err(
            "the item records no base commit to run the generator against".to_owned(),
        )),
        Err(JobError::Refused(error)) => Ok(Err(format!(
            "the item's base commit cannot be read ({})",
            error.message
        ))),
        Err(error) => Err(error),
    }
}

/// Runs the generator behind its checks. A run that they pass before and after, and that succeeds, is
/// judged by the Workflow once more, and that is the end of the job. Anything else ends it at the gate that
/// names the cause, or as failed with that cause when no gate can be made; no transition is verified then.
///
/// The record has the block `regeneration` before the run and after it, so a resume knows of a run that
/// was cut off. The processes of the run have a tag of its own, which is written before they start.
fn regenerate(
    site: &Site,
    record: &Value,
    fields: Fields,
    worker_outcome: &Value,
    random: Random,
) -> Result<Fields> {
    let block = required(record, "codex_carry")?;
    let role = text_of(block, "role")?;
    let (id, work_item_id) = (job_id(record)?, text_of(record, "work_item_id")?);
    let stage = generator_stage(&role)?;
    let root = site.managed_root;
    let mut held = record.clone();
    let seq = |held: &Value| held.get("event_seq").cloned().unwrap_or(Value::None);
    let with_run = |mut fields: Fields, run: Value, held: &Value| {
        set_field(&mut fields, "regeneration", run);
        set_field(&mut fields, "event_seq", seq(held));
        fields
    };
    let refuse = |held: &Value, why: NotMade, more: Vec<(&str, Value)>| {
        let ended = gate_fields(&fields, held, root, &why, site.interrupts)?;
        Ok(match ended {
            Some(ended) => with_run(ended, refused_block(stage, &why, more), held),
            // The bundle is still not that of the landed state, so the job has failed.
            None => {
                let observed = match field(&fields, "observed_phase_after") {
                    Value::Str(phase) => phase.as_str(),
                    _ => "",
                };
                let detail = vec![("detail", string(why.detail.as_str()))];
                let cause = why.cause.name();
                let evidence = failure_evidence(cause, observed, worker_outcome, detail);
                let mut ended = fields.clone();
                set_field(&mut ended, "status", string(STATUS_FAILED));
                set_field(&mut ended, "transition_verified", Value::Bool(false));
                set_field(&mut ended, "reconciliation_evidence", evidence);
                with_run(ended, refused_block(stage, &why, more), held)
            }
        })
    };

    let base = match base_commit(root, &work_item_id)? {
        Ok(base) => base,
        Err(detail) => {
            let cause = generator_run::Cause::GeneratorFailed;
            return refuse(&held, NotMade { cause, detail }, vec![]);
        }
    };
    let tag = random(8).map_err(JobError::Raised)?;
    let tag = format!("{id}-regeneration-{tag}");
    let run_block = |reached: &str| {
        vec![
            ("stage", string(reached)),
            ("argument", string(stage.name())),
            ("ownership_tag", string(tag.as_str())),
        ]
    };
    let carry_base = get(block, "base_commit")?.py_str();
    let carry_base = carry_base.map_err(JobError::Raised)?;
    let is_landed = lands_commits(&role);
    let head = match is_landed {
        true => current_head(root, site.interrupts)?,
        false => None,
    };
    let landed = is_landed.then_some(Landed {
        base: &carry_base,
        head: head.as_deref(),
    });
    let base = match base {
        Value::Str(base) => Ok(base),
        // Python finds out where the base is first used, which is after the first two checks.
        base => {
            let landing = landed.map_or(Ok(()), |it| check_landing(root, it, site.interrupts));
            let checked = landing.and_then(|()| check_tree(root));
            let kind = base.type_name();
            let message = format!("expected string or bytes-like object, got '{kind}'");
            let error = WorkflowError::builtin("TypeError", message);
            Err(checked.map_or_else(|refusal| refusal, |()| Raised::Exception(error).into()))
        }
    };
    let run = |base: String| {
        let generation = Generation {
            root,
            stage,
            base_commit: &base,
            work_item_id: &work_item_id,
            landed,
            timeout: generator_run::TIMEOUT,
            ownership_tag: Some(&tag),
            interrupts: site.interrupts,
        };
        generator_run::run(&generation, &mut |reached| {
            let fields = vec![("regeneration", dict(run_block(reached)))];
            let event = format!("regeneration_{reached}");
            let written = site.write(&mut held, fields, &event, &Value::None);
            written
                .map_err(|error| raised(error, GeneratorError::Raised, GeneratorError::Interrupted))
        })
    };
    let ran = match base.and_then(run) {
        Ok(ran) => ran,
        Err(error) => {
            let printed = match &error {
                GeneratorError::Refused(refusal) => refusal.evidence.clone(),
                _ => Vec::new(),
            };
            let of = |name: &'static str| {
                let found = printed.iter().find(|(key, _)| key == name);
                found.map(|(_, value)| (name, value.clone()))
            };
            let printed = ["returncode", "stdout_tail", "stderr_tail"];
            let printed = printed.into_iter().filter_map(of).collect();
            return refuse(&held, generator_stop(error)?, printed);
        }
    };
    let mut finished = run_block("finished");
    finished.extend([
        ("returncode", Value::int(ran.returncode)),
        ("stdout_tail", Value::Str(ran.stdout_tail)),
        ("stderr_tail", Value::Str(ran.stderr_tail)),
    ]);
    let finished = dict(finished);
    let written = vec![("regeneration", finished.clone())];
    site.write(&mut held, written, "regeneration_finished", &Value::None)?;
    let (Judgement::Ending(ended) | Judgement::Regenerate(ended)) =
        judge(site, &held, worker_outcome, Judged::Regenerated)?;
    Ok(with_run(ended, finished, &held))
}

/// Brings a job of a carried role whose Controller was lost to its end. Its processes are ended, never
/// followed. A worker that never started leaves nothing; one that failed has nothing carried back and its
/// clone is kept; the work of any other is carried back from the clone, from where it stopped.
///
/// An error of [`end_group`] comes before anything is written.
pub fn reconcile_codex_carry(
    site: &Site,
    mut record: Value,
    processes: &JobProcesses,
    random: Random,
) -> Result<Value> {
    end_group(&record, processes, site)?;
    settle_credentials(&record, site.runtime_root)?;
    let id = job_id(&record)?;
    let outcome = match record.get("status") == Some(&string(STATUS_COMPLETED)) {
        true => get(&record, "worker_outcome")?.clone(),
        false => Value::None,
    };
    match carry_back(site, &mut record, &id, &outcome) {
        Ok(()) => {}
        Err(CarryFailure::Job(error)) => return Err(error),
        Err(CarryFailure::Refused(refusal)) => {
            let time = now(site.clock);
            let fields = carry_failure_fields(&record, site, &refusal)?;
            settle_worker_dir(site.runtime_root, &id, true);
            return end(site, record, fields, time);
        }
    }
    let fields = carry_resolution(site, &record, &outcome, random)?;
    end(site, record, fields, now(site.clock))
}

fn carry_back(
    site: &Site,
    record: &mut Value,
    id: &str,
    outcome: &Value,
) -> Result<(), CarryFailure> {
    let set = carry_set_of(record, site.managed_root)?;
    let has_failed = !matches!(outcome, Value::None) && *outcome != string(SUCCESS);
    let has_run = carry_worker_ran(record)?;
    if !has_run {
        let layout = WorkerLayout::new(site.runtime_root, id);
        let mut block = required(record, "codex_carry")?.clone();
        recover::<CarryFailure>(
            site.managed_root,
            &layout,
            &set,
            &mut block,
            false,
            &mut |_| Ok(()),
            None,
            || Ok(()),
            site.interrupts,
        )?;
    } else if !has_failed {
        let digests = script_digests(record)?;
        complete_carry(site, record, &set, &digests)?;
    }
    settle_worker_dir(site.runtime_root, id, has_run && has_failed);
    Ok(())
}

/// Writes the end of a reconciled job, with a clone that still stands named.
fn end(site: &Site, mut record: Value, fields: Fields, time: Value) -> Result<Value> {
    for (key, value) in fields {
        set(&mut record, &key, value);
    }
    set(&mut record, "reconciled_at", time.clone());
    set(&mut record, "updated_at", time);
    name_kept_clone(&mut record, site.runtime_root, None)?;
    let (id, details) = (job_id(&record)?, reconciled_details(&record));
    let root = site.runtime_root;
    persist(root, &id, &mut record, "reconciled", &details, site.clock)?;
    Ok(record)
}

/// Ends a carried job that is abandoned, or whose Workflow release changed, as far as it is not the
/// record: nothing is carried back and nothing lands. A landing that was begun is looked at, and its ref
/// goes: its final block is in `record` then, which is not written. The clone is kept when the worker ran.
pub fn end_without_carry_out(site: &Site, record: &mut Value) -> Result<Option<Recovered>> {
    let has_run = carry_worker_ran(record)?;
    let role = get(required(record, "codex_carry")?, "role")?.py_str();
    let is_landing = lands_commits(&role.map_err(JobError::Raised)?);
    let worker = get(record, "codex_worker")?;
    let has_landing =
        worker.truthy() && matches!(get(worker, "landing")?, Value::Dict(_)) && has_run;
    let id = job_id(record)?;
    let mut recovered = None;
    if is_landing && has_landing {
        let found = recover_with(site.managed_root, record, site.runners, site.interrupts)?;
        let block = end_landing_ref(site, &found, &id)?;
        set_landing(record, block);
        recovered = Some(Recovered {
            is_refused: found.cause.is_some(),
            clone: found.clone,
        });
    }
    settle_worker_dir(site.runtime_root, &id, has_run);
    Ok(recovered)
}

/// Why the implementer's last review does not start.
#[derive(Clone, Debug)]
pub enum SelfReviewRefused {
    /// A claim or an amendment, or a managed repository with changes.
    Claims(ClaimsError),
    /// Any other reason why no clone can be made.
    Tree(TreeError),
}

/// Refuses a managed repository that the implementer's last review may not start from: one with a claim or
/// an amendment that the clone would not show, or one whose branch moved or whose tree is not clean.
/// `runner` runs the Git commands of the look for claims.
pub fn check_self_review_tree(
    root: &Path,
    layout: &WorkerLayout,
    base: &str,
    work_item_id: &str,
    runner: &Runner,
    interrupts: &Interrupts,
) -> Result<(), SelfReviewRefused> {
    let interrupted = |_| SelfReviewRefused::Tree(TreeError::Interrupted);
    interrupts.check().map_err(interrupted)?;
    let claims = checkpoint_claims::check(root, work_item_id, runner);
    interrupts.check().map_err(interrupted)?;
    claims.map_err(SelfReviewRefused::Claims)?;
    let options = codex_worker_tree::Options::default();
    match check_managed(root, layout, base, &options, interrupts) {
        Ok(_) => Ok(()),
        Err(TreeError::Refused(error))
            if error.cause == codex_worker_tree::Cause::ManagedTreeNotClean =>
        {
            let message = "the managed repository has uncommitted changes, which a clone cannot receive and a \
                           landing could not return";
            let cause = checkpoint_claims::Cause::TreeNotClean;
            let refused = ManagedStateRefused::new(cause, message, error.evidence);
            Err(SelfReviewRefused::Claims(refused.into()))
        }
        Err(error) => Err(SelfReviewRefused::Tree(error)),
    }
}
