//! The commands `verify-claude` and `verify-codex`: what [`crate::verify_command`] does, for this
//! program, its runtime root and the user's own login.

use workflow_core::clock::SystemClock;

use super::pinned::Pinned;
use super::{Failure, Invocation, Result, EXIT_OK};
use crate::codex_sandbox::StandIns;
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review::{Interpreter, ReviewError, VERIFIED_NATIVE_BUILDS};
use crate::gitrepo::subprocess::environ;
use crate::runtime::Raised;
use crate::verify_command::{
    claude_home, codex_home, probe_claude, probe_codex, verify_claude, verify_codex, CommandError,
    Options,
};

impl From<CommandError> for Failure {
    fn from(error: CommandError) -> Self {
        let refusal = error.refusal().map(ToOwned::to_owned);
        match (refusal, error) {
            (Some(message), _) => ControllerError::new(ErrorKind::ControllerError, message).into(),
            (None, CommandError::Other(ReviewError::Raised(Raised::Exception(error)))) => {
                error.into()
            }
            // Every other kind is a refusal.
            (None, _) => Failure::Interrupted,
        }
    }
}

impl Invocation<'_> {
    pub(super) fn verify(&mut self, pinned: &Pinned) -> Result<u8> {
        let is_claude = self.args.command() == "verify-claude";
        let named = if is_claude {
            "claude_binary"
        } else {
            "codex_binary"
        };
        let options = Options {
            binary: self.args.text(named),
            force: self.args.flag("force"),
            runtime_root: pinned.runtime_root,
            controller_version: &pinned.identity.version,
            clock: &SystemClock,
        };
        let (root, interrupts) = (pinned.runtime_root, self.interrupts);
        if is_claude {
            let home = claude_home(&environ())?;
            let probe = |binary: &_| probe_claude(binary, root, &home, interrupts);
            verify_claude(&options, &VERIFIED_NATIVE_BUILDS, &probe, self.out)?;
        } else {
            let home = codex_home(&environ())?;
            let stand_ins = StandIns {
                interpreter: Interpreter::own_program(pinned.program.path.as_os_str()),
                prefixes: &[],
            };
            let probe = |binary: &_, report: &dyn Fn(&str)| {
                probe_codex(binary, root, &home, stand_ins, report, interrupts)
            };
            verify_codex(&options, &probe, self.out)?;
        }
        Ok(EXIT_OK)
    }
}
