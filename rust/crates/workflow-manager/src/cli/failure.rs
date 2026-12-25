//! What a command ends with when it cannot go on, and `main`'s way with each.

use workflow_core::errors::WorkflowError;
use workflow_platform::process::Interrupted;

use crate::advice;
use crate::compatibility::{ContainmentError, PlanError};
use crate::install::InstallError;
use crate::installation::InstallationError;
use crate::release::ReleaseError;
use crate::retention_alert::Failure;
use crate::source::SourceError;

#[derive(Debug)]
pub(super) enum Raised {
    /// The resolver's refusals, `ReleaseIntegrityError` and any other Python exception.
    Source(SourceError),
    /// `InstallError` and its own subclasses.
    Install(InstallError),
    Installation(InstallationError),
    Containment(ContainmentError),
    /// `KeyboardInterrupt`.
    Interrupted,
}

pub(super) type Result<T> = std::result::Result<T, Raised>;

impl From<SourceError> for Raised {
    fn from(error: SourceError) -> Self {
        if error.is_a("KeyboardInterrupt") {
            Raised::Interrupted
        } else {
            Raised::Source(error)
        }
    }
}

impl From<ReleaseError> for Raised {
    fn from(error: ReleaseError) -> Self {
        SourceError::Release(error).into()
    }
}

impl From<WorkflowError> for Raised {
    fn from(error: WorkflowError) -> Self {
        SourceError::from(error).into()
    }
}

impl From<Interrupted> for Raised {
    fn from(_: Interrupted) -> Self {
        Raised::Interrupted
    }
}

impl From<InstallationError> for Raised {
    fn from(error: InstallationError) -> Self {
        match error {
            InstallationError::Python(error) => error.into(),
            other => Raised::Installation(other),
        }
    }
}

impl From<InstallError> for Raised {
    fn from(error: InstallError) -> Self {
        match error {
            InstallError::Installation(error) => error.into(),
            InstallError::Release(error) => error.into(),
            InstallError::Python(error) => error.into(),
            InstallError::Interrupted => Raised::Interrupted,
            other => Raised::Install(other),
        }
    }
}

impl From<PlanError> for Raised {
    fn from(error: PlanError) -> Self {
        match error {
            PlanError::Containment(error) => Raised::Containment(error),
            PlanError::Python(error) => error.into(),
        }
    }
}

impl From<Failure> for Raised {
    fn from(error: Failure) -> Self {
        match error {
            Failure::Interrupted => Raised::Interrupted,
            Failure::Refused(error) => error.into(),
            // A boundary kept only the class.
            Failure::Exception(class) => WorkflowError::stdlib(class, "").into(),
        }
    }
}

/// The class of the exception a boundary of `retention_alert` sees.
impl From<Raised> for Failure {
    fn from(error: Raised) -> Self {
        match error {
            Raised::Interrupted => Failure::Interrupted,
            Raised::Install(error) => error.into(),
            Raised::Installation(error) => error.into(),
            Raised::Containment(_) => Failure::Exception("ContainmentError"),
            Raised::Source(error) => match error {
                SourceError::NotPublished(_) => Failure::Exception("ReleaseNotPublishedError"),
                SourceError::Unavailable(_) => Failure::Exception("ReleaseUnavailableError"),
                SourceError::Floor(_) => Failure::Exception("ReleaseFloorError"),
                SourceError::Incompatible(_) => Failure::Exception("ReleaseIncompatibleError"),
                SourceError::Discovery(_) => Failure::Exception("DiscoveryFailure"),
                SourceError::Release(error) => error.into(),
            },
        }
    }
}

/// Discovery could not look: `DiscoveryFailure`, `ReleaseUnavailableError` or an `OSError`.
pub(super) fn unreachable(error: &SourceError) -> bool {
    matches!(
        error,
        SourceError::Discovery(_) | SourceError::Unavailable(_)
    ) || error.is_a("OSError")
}

pub(super) fn integrity(error: &SourceError) -> bool {
    matches!(error, SourceError::Release(ReleaseError::Integrity(_)))
}

impl Raised {
    pub(super) fn not_managed(message: String) -> Self {
        Raised::Install(InstallError::NotManaged(message))
    }

    /// One of `RELEASE_ERRORS`: no usable release.
    pub(super) fn is_release_error(&self) -> bool {
        matches!(
            self,
            Raised::Source(
                SourceError::NotPublished(_)
                    | SourceError::Unavailable(_)
                    | SourceError::Floor(_)
                    | SourceError::Incompatible(_)
                    | SourceError::Release(ReleaseError::Integrity(_))
            )
        )
    }

    /// The exit status of `main`'s clause for it; `None` for what no clause takes.
    pub(super) fn status(&self) -> Option<u8> {
        if self.is_release_error() {
            return Some(1);
        }
        match self {
            Raised::Install(_) | Raised::Installation(_) | Raised::Containment(_) => Some(2),
            Raised::Source(SourceError::Release(ReleaseError::Python(error))) => {
                if error.is_a("FileNotFoundError") || error.is_a("ValueError") {
                    Some(2)
                } else {
                    error.is_a("OSError").then_some(1)
                }
            }
            Raised::Source(_) | Raised::Interrupted => None,
        }
    }

    /// `str(exc)`
    pub(super) fn message(&self) -> String {
        match self {
            Raised::Source(error) => error.to_string(),
            Raised::Containment(error) => error.message.clone(),
            Raised::Installation(error) => match error {
                InstallationError::Corrupt(message) => message.clone(),
                InstallationError::UnsupportedSchema(error) => error.message.clone(),
                InstallationError::NotInstalled(message) => message.clone(),
                InstallationError::Python(error) => error.message().to_owned(),
            },
            Raised::Install(error) => match error {
                InstallError::Install(message)
                | InstallError::AlreadyManaged(message)
                | InstallError::NotManaged(message)
                | InstallError::TargetNotFound(message)
                | InstallError::NotAGitRepository(message)
                | InstallError::UnknownProfile(message)
                | InstallError::Collision { message, .. }
                | InstallError::Drift { message, .. } => message.clone(),
                // `From<InstallError>` puts these elsewhere.
                InstallError::Installation(_)
                | InstallError::Release(_)
                | InstallError::Python(_)
                | InstallError::Interrupted => String::new(),
            },
            Raised::Interrupted => String::new(),
        }
    }

    /// The line `_print_error` writes. A drift and a collision go without `error:`: their first
    /// words are quoted by the documentation.
    pub(super) fn line(&self) -> String {
        match self {
            Raised::Install(InstallError::Drift { message, .. })
            | Raised::Install(InstallError::Collision { message, .. }) => message.clone(),
            _ => format!("error: {}", self.message()),
        }
    }

    /// The last line of Python's traceback.
    pub(super) fn uncaught(&self) -> String {
        let class = match self {
            Raised::Source(SourceError::Release(ReleaseError::Python(error))) => error.class(),
            Raised::Source(SourceError::Discovery(_)) => "DiscoveryFailure",
            _ => "Exception",
        };
        format!("{class}: {}", self.message())
    }

    pub(super) fn advice(&self) -> advice::Failure<'_> {
        match self {
            Raised::Source(error) => advice::Failure::Source(error),
            Raised::Install(error) => advice::Failure::from(error),
            Raised::Installation(error) => advice::Failure::Installation(error),
            Raised::Containment(error) => advice::Failure::Containment(error),
            Raised::Interrupted => advice::Failure::NoStep,
        }
    }
}
