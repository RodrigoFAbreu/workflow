//! What is left of a carry whose job ended early.

use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_is_dir;
use workflow_platform::process::Interrupts;

use super::block::{
    get, is_text, items, recorded_clone, CARRIED_IN, DONE, OUT, PREPARING, WORKER_RAN,
};
use super::member::read_member;
use super::outward::{check_out_with, check_state_entry, clone_gone, state_payload, write_out};
use super::{
    remove_carry, with_runners, CarrySet, CarryStop, OutPlan, Outcome, Persist, Result, Runners,
    Write, STATE_PATH,
};
use crate::codex_worker_sandbox::WorkerLayout;
use crate::protocol::Digests;
use crate::usage::index;
use crate::value::Value;

/// What a recovery did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Recovery {
    /// No worker ran: the clone is removed, and nothing is written.
    NotStarted,
    /// The changes of the worker are written, now and before.
    CarriedOut(Outcome),
    /// There was nothing left to do.
    Done,
}

/// Finishes or ends a carry from its block. `worker_started` says whether the job's record names a worker
/// process. `before_write` runs once between the checks and the first write; its error ends the carry with
/// nothing written. At stage `out` it does not run: what it stands for is done by then.
#[allow(clippy::too_many_arguments, reason = "as in Python")]
pub fn recover<E: From<CarryStop>>(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &mut Value,
    worker_started: bool,
    persist: &mut Persist,
    digests: Option<&Digests>,
    before_write: impl FnOnce() -> Result<(), E>,
    interrupts: &Interrupts,
) -> Result<Recovery, E> {
    with_runners(&layout.base(), |runners| {
        recover_with(
            root,
            layout,
            set,
            block,
            worker_started,
            persist,
            digests,
            before_write,
            runners,
            interrupts,
        )
    })
}

/// [`recover`] with the runs of its Git commands as an argument.
#[allow(clippy::too_many_arguments, reason = "as in Python")]
pub fn recover_with<E: From<CarryStop>>(
    root: &Path,
    layout: &WorkerLayout,
    set: &CarrySet,
    block: &mut Value,
    worker_started: bool,
    persist: &mut Persist,
    digests: Option<&Digests>,
    before_write: impl FnOnce() -> Result<(), E>,
    runners: &Runners,
    interrupts: &Interrupts,
) -> Result<Recovery, E> {
    let stage = index(block, "stage").map_err(CarryStop::from)?;
    let is = |wanted| is_text(stage, wanted);
    if is(DONE) {
        return Ok(Recovery::Done);
    }
    if is(PREPARING) || (is(CARRIED_IN) && !worker_started) {
        remove_carry(layout);
        return Ok(Recovery::NotStarted);
    }
    let is_out = is(OUT);
    if !(is(CARRIED_IN) || is(WORKER_RAN) || is_out) {
        let stage = stage.py_repr().map_err(CarryStop::from)?;
        let message = format!("unknown carry stage {stage}");
        return Err(CarryStop::from(WorkflowError::builtin("ValueError", message)).into());
    }
    if !py_is_dir(&recorded_clone(block)?.path) {
        return Err(clone_gone(layout, block, root).into());
    }
    let plan = if is_out {
        let plan = recorded_plan(layout, block, root)?;
        check_state_entry(root, set, block, plan.state.as_ref())?;
        plan
    } else {
        let plan = check_out_with(root, layout, set, block, runners, interrupts)?;
        before_write()?;
        plan
    };
    let outcome = write_out(
        root, layout, set, block, &plan, persist, digests, interrupts,
    )?;
    Ok(Recovery::CarriedOut(outcome))
}

/// The plan of a block at stage `out`. The entry of the state file is read again from the kept clone, with
/// the same check as before.
fn recorded_plan(layout: &WorkerLayout, block: &Value, root: &Path) -> Result<OutPlan> {
    let mut recorded = items(index(block, "writes")?)?.to_vec();
    recorded.sort_by(|(a, _), (b, _)| a.cmp(b));
    let writes = recorded.into_iter().map(|(rel, write)| {
        Ok(Write {
            sha256: index(&write, "sha256")?.clone(),
            mode: index(&write, "mode")?.clone(),
            rel,
        })
    });
    let writes = writes.collect::<Result<_>>()?;
    let mut state = None;
    if get(block, "state")?.truthy() {
        let clone = recorded_clone(block)?.path;
        let Some(member) = read_member(&clone, STATE_PATH)? else {
            return Err(clone_gone(layout, block, root));
        };
        let work_item_id = index(block, "work_item_id")?;
        state = Some(state_payload(layout, block, &member.data, work_item_id)?);
    }
    Ok(OutPlan { writes, state })
}
