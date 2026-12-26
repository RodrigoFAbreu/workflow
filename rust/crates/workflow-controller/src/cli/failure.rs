//! What ends a command before its last line.

use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupted;

use super::usage_text::UsageWaitInterrupted;
use crate::errors::{ControllerError, ErrorKind};
use crate::functional_review;
use crate::gitrepo::GitRepoError;
use crate::job::OtherRefusal;
use crate::milestone_branch::WaitInterrupted;
use crate::review::{snapshot::raised, ReviewError};
use crate::runtime::Raised;
use crate::workflow_contract::QueryError;

#[derive(Debug)]
pub(super) enum Failure {
    /// A refusal of the Controller.
    Refused(ControllerError),
    /// A refusal of the Controller whose class has no [`ErrorKind`].
    OtherRefused(OtherRefusal),
    /// Any other exception.
    Raised(WorkflowError),
    /// A Ctrl-C while `run` waited for something outside.
    WaitInterrupted(WaitInterrupted),
    /// A Ctrl-C while a command paused for the usage budget.
    UsageWaitInterrupted(UsageWaitInterrupted),
    /// Any other Ctrl-C.
    Interrupted,
}

pub(super) type Result<T, E = Failure> = std::result::Result<T, E>;

impl From<ControllerError> for Failure {
    fn from(error: ControllerError) -> Self {
        Failure::Refused(error)
    }
}

impl From<WorkflowError> for Failure {
    fn from(error: WorkflowError) -> Self {
        if error.is_a("KeyboardInterrupt") {
            Failure::Interrupted
        } else {
            Failure::Raised(error)
        }
    }
}

impl From<Raised> for Failure {
    fn from(error: Raised) -> Self {
        match error {
            Raised::Refusal(error) => error.into(),
            Raised::Exception(error) => error.into(),
        }
    }
}

impl From<QueryError> for Failure {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::Refused(error) => error.into(),
            QueryError::Raised(error) => error.into(),
            QueryError::Interrupted => Failure::Interrupted,
        }
    }
}

impl From<GitRepoError> for Failure {
    fn from(error: GitRepoError) -> Self {
        match error {
            GitRepoError::Refused(error) => error.into(),
            GitRepoError::Raised(error) => raised(error).into(),
        }
    }
}

impl From<ReviewError> for Failure {
    fn from(error: ReviewError) -> Self {
        match error {
            ReviewError::Raised(error) => error.into(),
            ReviewError::Interrupted => Failure::Interrupted,
        }
    }
}

impl From<functional_review::ReviewError> for Failure {
    fn from(error: functional_review::ReviewError) -> Self {
        match error {
            functional_review::ReviewError::Refused(refusal) => {
                let error = ControllerError::new(ErrorKind::ControllerError, refusal.message);
                error.with_evidence(refusal.evidence).into()
            }
            functional_review::ReviewError::Raised(error) => error.into(),
            functional_review::ReviewError::Interrupted => Failure::Interrupted,
        }
    }
}

impl From<WaitInterrupted> for Failure {
    fn from(wait: WaitInterrupted) -> Self {
        Failure::WaitInterrupted(wait)
    }
}

impl From<Interrupted> for Failure {
    fn from(_: Interrupted) -> Self {
        Failure::Interrupted
    }
}

impl Failure {
    /// What the user reads on stderr. For an exception that nothing caught it is the last line of
    /// Python's traceback.
    pub(super) fn line(&self) -> Option<String> {
        match self {
            Failure::Refused(error) => Some(format!("error: {}", error.message)),
            Failure::OtherRefused(error) => Some(format!("error: {}", error.message)),
            Failure::WaitInterrupted(wait) => Some(format!("error: {}", wait.message())),
            Failure::UsageWaitInterrupted(wait) => Some(format!("error: {}", wait.message())),
            Failure::Interrupted => None,
            Failure::Raised(error) if error.message().is_empty() => Some(error.class().to_owned()),
            Failure::Raised(error) => Some(format!("{}: {}", error.class(), error.message())),
        }
    }
}
