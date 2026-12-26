//! `retention-cleanup`: the preview, or the run that `--confirm` holds the sentence of.

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::path_text;
use workflow_pyvalue::value::Value;

use super::failure::{Raised, Result};
use super::{io, Cli, Ending, Output, NOT_PORTED};
use crate::advice;
use crate::installation::{is_managed, not_managed_text};
use crate::pyops::shell_quoted;
use crate::retention::PROGRAM;
use crate::retention_alert::{self as alert, Failure};
use crate::retention_cleanup::{
    confirmation_holds, plan_digest, preflight, preview_lines, select, Refusal, Stop,
};
use crate::retention_policy;
use crate::retention_run::{self, Settings};
use crate::retention_unattended::argument_refusal;
use crate::source::{not_a_version, Origin as VersionOrigin};

const REFUSED: Ending = Ending::Status(2);

fn refuse(refusal: &Refusal) -> Ending {
    io::error_line(&format!("error: {}", refusal.cause));
    io::error_line(&format!("next: {}", refusal.step));
    REFUSED
}

impl Cli<'_> {
    pub(super) fn retention_cleanup(&self, output: &mut Output) -> Result<Ending> {
        let target = self.target();
        let options = &self.options;
        let confirm = options.confirm.as_deref();
        if let Some(found) = argument_refusal(target, confirm, options.unattended, options.json) {
            return Ok(refuse(&found));
        }
        if options.unattended {
            io::error_line("workflow-manager: `retention-cleanup --unattended` is not ported yet");
            return Ok(Ending::Status(NOT_PORTED));
        }
        if !is_managed(target) {
            return Err(Raised::not_managed(not_managed_text(target)));
        }
        let installed = self.recorded()?;
        let record_refusal = || -> Result<Refusal> {
            let error = not_a_version(&installed, VersionOrigin::Record);
            let cause = format!("could not resolve the target release: {error}");
            let error = Raised::from(error);
            let step = advice::next_step(error.advice(), &self.context(false)?);
            Ok(Refusal {
                cause,
                step: step.unwrap_or_default(),
            })
        };
        // It holds the release's copy of the script until the last call has ended.
        let cleared = preflight(
            target,
            &installed,
            || {
                let destinations = self.readonly_destinations(&installed)?;
                self.installed_script_state(&installed, &destinations)
            },
            || {
                alert::release_script(target, &installed, || {
                    let destinations = self.readonly_destinations(&installed)?;
                    Ok::<_, Failure>(self.installed_release(&installed, &destinations)?)
                })
            },
            Some(&record_refusal),
            false,
            self.interrupts,
        );
        let cleared = match cleared {
            Ok(cleared) => cleared,
            Err(Stop::Refusal(found)) => return Ok(refuse(&found)),
            Err(Stop::Raised(error)) => return Err(error),
        };
        let plan = select(&cleared.state, &cleared.report);
        let Some(confirm) = confirm.filter(|_| !plan.items.is_empty()) else {
            let extra = retention_policy::unattended_lines(&cleared.state, target, false);
            output.lines(&preview_lines(&plan, target, &extra));
            return Ok(Ending::Status(0));
        };
        if !confirmation_holds(&Value::Str(confirm.to_owned()), &plan_digest(&plan)) {
            return Ok(refuse(&Refusal {
                cause: "retention cleanup: --confirm does not hold the sentence for the current \
                        plan (the plan, the policy or the repository changed, or the sentence is \
                        wrong)"
                    .to_owned(),
                step: format!(
                    "run {PROGRAM} retention-cleanup {} to see the current plan and its sentence",
                    shell_quoted(&path_text(target))
                ),
            }));
        }
        let mut emit =
            |line: &str| -> std::result::Result<(), WorkflowError> { output.flushed_line(line) };
        let done = retention_run::run(
            target,
            &plan,
            cleared.script.path(),
            Settings::default(),
            &mut emit,
            self.interrupts,
        )?;
        if done.exit_code != 0 {
            io::error_line(&format!("error: {}", done.error.unwrap_or_default()));
            io::error_line(&format!("next: {}", done.next_step.unwrap_or_default()));
        }
        Ok(match done.interrupted {
            true => Ending::Reported(done.exit_code),
            false => Ending::Status(done.exit_code),
        })
    }
}
