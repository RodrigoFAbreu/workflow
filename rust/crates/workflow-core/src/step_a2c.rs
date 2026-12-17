//! Implementation steps (A2c).
use crate::git_transitions_5f::implementing_entry_status;
use crate::pyfmt::ops::py_subscript;
use crate::step_cli::{Ctx, Done, Opt, StepDef, StepError};

fn entry_check(ctx: &mut Ctx<'_>) -> Result<Done, StepError> {
    let status = implementing_entry_status(
        ctx.seams.git,
        &ctx.repo_root,
        ctx.work_item(),
        py_subscript(ctx.work_item(), "base_commit")?,
        "HEAD",
    )?;
    Ok(Done {
        result: "checked",
        fields: vec![("status", status)],
        commit: None,
    })
}

/// The implemented A2c steps.
pub static STEPS: [StepDef; 1] = [StepDef {
    noun: "impl",
    verb: "entry-check",
    options: &[Opt::any("--work-item")],
    item: true,
    run: entry_check,
}];
