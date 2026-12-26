//! Port of `workflow_manager/retention_unattended.py`: the unattended retention run. Only its
//! check of the arguments is ported.

use std::path::Path;

use workflow_core::pyfmt::os::path_text;

use crate::pyops::shell_quoted;
use crate::retention::PROGRAM;
use crate::retention_policy::Refusal;

/// The argument checks, before anything is read.
pub fn argument_refusal(
    target: &Path,
    confirm: Option<&str>,
    unattended: bool,
    json: bool,
) -> Option<Refusal> {
    let target = shell_quoted(&path_text(target));
    let again = format!("{PROGRAM} retention-cleanup {target}");
    let (cause, step) = if unattended && confirm.is_some() {
        (
            "retention cleanup: --confirm and --unattended cannot be combined (the per-plan \
             sentence and the adopted unattended policy are two authorities)",
            format!("run {again} --unattended alone, or {again} --confirm \"...\" alone"),
        )
    } else if json && !unattended {
        (
            "retention cleanup: --json is for the unattended run",
            format!("add --unattended, or run {again} without --json"),
        )
    } else {
        return None;
    };
    Some(Refusal {
        cause: cause.to_owned(),
        step,
    })
}
