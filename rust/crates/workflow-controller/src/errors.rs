//! Port of `controller/errors.py`: the refusal taxonomy.

use crate::value::Value;

/// The named Controller refusal classes.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ErrorKind {
    /// The base class of every named refusal.
    ControllerError,
    /// A write was attempted outside its permitted root.
    RuntimeContainmentError,
    /// The runtime root cannot be created or written.
    RuntimeRootUnwritableError,
    /// A command that writes ran from a Controller source tree with uncommitted changes.
    DirtyControllerSourceError,
    /// The immutable source snapshot could not be made or verified.
    SourceSnapshotError,
    /// The path is not inside a Git working tree.
    NotARepositoryError,
    /// The repository has no Workflow Manager installation manifest.
    UnmanagedRepositoryError,
    /// The installation manifest cannot be read as expected.
    MalformedInstallationManifestError,
    /// No usable `workflow-manager` executable was found.
    WorkflowManagerUnavailableError,
    /// `workflow-manager verify` or `status` did not exit 0.
    DriftedInstallationError,
    /// The installed Workflow version fails the baseline rule.
    UnsupportedWorkflowVersionError,
    /// The installed profile is not a supported one.
    UnsupportedInstallProfileError,
    /// The repository has no `WORKFLOW_STATE.json`.
    MissingWorkflowStateError,
    /// `WORKFLOW_STATE.json` cannot be read as expected.
    MalformedWorkflowStateError,
    /// A work item's phase is not in the closed set of known phases.
    UnknownPhaseError,
    /// No single work item can be chosen without a guess.
    AmbiguousWorkItemError,
    /// The work item's own registry cannot be trusted.
    MalformedTargetRegistryError,
    /// The directory of Workflow command files is missing.
    MissingCommandsDirectoryError,
    /// The phase has no action, no human gate and is not an inert phase.
    NoSupportedActionError,
    /// A phase that waits for a person was treated as an action.
    HumanGateError,
    /// The worker process could not be started.
    WorkerLaunchError,
    /// A failed worker result was treated as a success.
    WorkerFailedError,
    /// An interrupted worker result was treated as a success.
    WorkerInterruptedError,
    /// An ambiguous worker result was treated as a success.
    WorkerAmbiguousResultError,
    /// An unfinished job record could not be believed, so the resume stopped.
    StaleJobRecordError,
    /// A launched job's target changed in a way the Controller cannot explain.
    UnreconcilableJobError,
    /// The Controller source declares an older generation than the running one.
    GenerationHandoffPendingError,
    /// A command that only a person may run was requested.
    UserOnlyCommandError,
    /// The lifecycle lock is held, or a recorded worker may still run (exit 45).
    LifecycleWorkerActiveError,
    /// The recorded worker cannot be checked from here, and nobody acknowledged that.
    LifecycleWorkerUnverifiableError,
    /// Processes of the worker were still alive after the wait for them ended.
    OwnedWorkDetachedError,
    /// The lifecycle lock failed for a reason other than being held.
    LifecycleLockError,
    /// The target exists, but its Git directory cannot be resolved.
    GitDirectoryUnresolvableError,
    /// An earlier job of this target still has to be reconciled.
    PendingJobReconciliationError,
    /// `resume --abandon` named a job that cannot be abandoned.
    JobAbandonRefusedError,
    /// The `--routing-config` file cannot be used.
    RoutingConfigError,
    /// The user settings file cannot be used.
    SettingsError,
    /// A committed repository policy is invalid.
    InvalidRepositoryPolicyError,
    /// A Git call failed, or its precondition did not hold.
    GitOperationError,
    /// The forge's answer refuses the operation.
    ForgeError,
    /// The outcome of a `gh` call cannot be classified.
    ForgeUndecidableError,
    /// The release transaction refused to act.
    ReleaseTransactionError,
    /// A milestone branch check or binding write refused.
    BranchBindingError,
    /// A branch was not in the state the previous action should have left.
    BranchInvariantViolatedError,
    /// A Workflow query gave no answer the Controller may act on.
    WorkflowQueryError,
    /// The installed Workflow release is not the one in use, or is unknown.
    WorkflowReleaseChangedError,
    /// A protocol operation gave no usable answer, or a refusal.
    WorkflowProtocolFailedError,
    /// A protocol operation answered with a well-formed refusal.
    WorkflowProtocolRefusedError,
    /// The Workflow and the Controller do not speak the same protocol version.
    WorkflowProtocolUnsupportedError,
    /// A title is not a Conventional Commit the policy accepts.
    InvalidTitleError,
    /// The shared usage record cannot be used.
    UsageRecordError,
    /// A review launch was refused before anything started.
    ReviewLaunchRefusedError,
    /// A harness was asked for a role it does not declare.
    HarnessRoleError,
    /// The harness is not registered.
    UnknownHarnessError,
    /// The forge kind is not registered.
    ForgeKindUnregisteredError,
    /// A command could not be rendered for the harness.
    CommandRenderError,
    /// The record of a review by Codex has no stage or no ending that this Controller knows.
    CodexReviewRecoveryError,
}

/// Every error kind in Python source order; the last one is of `controller/codex_review_role.py`.
pub const ALL: &[ErrorKind] = &[
    ErrorKind::ControllerError,
    ErrorKind::RuntimeContainmentError,
    ErrorKind::RuntimeRootUnwritableError,
    ErrorKind::DirtyControllerSourceError,
    ErrorKind::SourceSnapshotError,
    ErrorKind::NotARepositoryError,
    ErrorKind::UnmanagedRepositoryError,
    ErrorKind::MalformedInstallationManifestError,
    ErrorKind::WorkflowManagerUnavailableError,
    ErrorKind::DriftedInstallationError,
    ErrorKind::UnsupportedWorkflowVersionError,
    ErrorKind::UnsupportedInstallProfileError,
    ErrorKind::MissingWorkflowStateError,
    ErrorKind::MalformedWorkflowStateError,
    ErrorKind::UnknownPhaseError,
    ErrorKind::AmbiguousWorkItemError,
    ErrorKind::MalformedTargetRegistryError,
    ErrorKind::MissingCommandsDirectoryError,
    ErrorKind::NoSupportedActionError,
    ErrorKind::HumanGateError,
    ErrorKind::WorkerLaunchError,
    ErrorKind::WorkerFailedError,
    ErrorKind::WorkerInterruptedError,
    ErrorKind::WorkerAmbiguousResultError,
    ErrorKind::StaleJobRecordError,
    ErrorKind::UnreconcilableJobError,
    ErrorKind::GenerationHandoffPendingError,
    ErrorKind::UserOnlyCommandError,
    ErrorKind::LifecycleWorkerActiveError,
    ErrorKind::LifecycleWorkerUnverifiableError,
    ErrorKind::OwnedWorkDetachedError,
    ErrorKind::LifecycleLockError,
    ErrorKind::GitDirectoryUnresolvableError,
    ErrorKind::PendingJobReconciliationError,
    ErrorKind::JobAbandonRefusedError,
    ErrorKind::RoutingConfigError,
    ErrorKind::SettingsError,
    ErrorKind::InvalidRepositoryPolicyError,
    ErrorKind::GitOperationError,
    ErrorKind::ForgeError,
    ErrorKind::ForgeUndecidableError,
    ErrorKind::ReleaseTransactionError,
    ErrorKind::BranchBindingError,
    ErrorKind::BranchInvariantViolatedError,
    ErrorKind::WorkflowQueryError,
    ErrorKind::WorkflowReleaseChangedError,
    ErrorKind::WorkflowProtocolFailedError,
    ErrorKind::WorkflowProtocolRefusedError,
    ErrorKind::WorkflowProtocolUnsupportedError,
    ErrorKind::InvalidTitleError,
    ErrorKind::UsageRecordError,
    ErrorKind::ReviewLaunchRefusedError,
    ErrorKind::HarnessRoleError,
    ErrorKind::UnknownHarnessError,
    ErrorKind::ForgeKindUnregisteredError,
    ErrorKind::CommandRenderError,
    ErrorKind::CodexReviewRecoveryError,
];
impl ErrorKind {
    /// Return the Python class name.
    pub const fn class_name(self) -> &'static str {
        match self {
            Self::ControllerError => "ControllerError",
            Self::RuntimeContainmentError => "RuntimeContainmentError",
            Self::RuntimeRootUnwritableError => "RuntimeRootUnwritableError",
            Self::DirtyControllerSourceError => "DirtyControllerSourceError",
            Self::SourceSnapshotError => "SourceSnapshotError",
            Self::NotARepositoryError => "NotARepositoryError",
            Self::UnmanagedRepositoryError => "UnmanagedRepositoryError",
            Self::MalformedInstallationManifestError => "MalformedInstallationManifestError",
            Self::WorkflowManagerUnavailableError => "WorkflowManagerUnavailableError",
            Self::DriftedInstallationError => "DriftedInstallationError",
            Self::UnsupportedWorkflowVersionError => "UnsupportedWorkflowVersionError",
            Self::UnsupportedInstallProfileError => "UnsupportedInstallProfileError",
            Self::MissingWorkflowStateError => "MissingWorkflowStateError",
            Self::MalformedWorkflowStateError => "MalformedWorkflowStateError",
            Self::UnknownPhaseError => "UnknownPhaseError",
            Self::AmbiguousWorkItemError => "AmbiguousWorkItemError",
            Self::MalformedTargetRegistryError => "MalformedTargetRegistryError",
            Self::MissingCommandsDirectoryError => "MissingCommandsDirectoryError",
            Self::NoSupportedActionError => "NoSupportedActionError",
            Self::HumanGateError => "HumanGateError",
            Self::WorkerLaunchError => "WorkerLaunchError",
            Self::WorkerFailedError => "WorkerFailedError",
            Self::WorkerInterruptedError => "WorkerInterruptedError",
            Self::WorkerAmbiguousResultError => "WorkerAmbiguousResultError",
            Self::StaleJobRecordError => "StaleJobRecordError",
            Self::UnreconcilableJobError => "UnreconcilableJobError",
            Self::GenerationHandoffPendingError => "GenerationHandoffPendingError",
            Self::UserOnlyCommandError => "UserOnlyCommandError",
            Self::LifecycleWorkerActiveError => "LifecycleWorkerActiveError",
            Self::LifecycleWorkerUnverifiableError => "LifecycleWorkerUnverifiableError",
            Self::OwnedWorkDetachedError => "OwnedWorkDetachedError",
            Self::LifecycleLockError => "LifecycleLockError",
            Self::GitDirectoryUnresolvableError => "GitDirectoryUnresolvableError",
            Self::PendingJobReconciliationError => "PendingJobReconciliationError",
            Self::JobAbandonRefusedError => "JobAbandonRefusedError",
            Self::RoutingConfigError => "RoutingConfigError",
            Self::SettingsError => "SettingsError",
            Self::InvalidRepositoryPolicyError => "InvalidRepositoryPolicyError",
            Self::GitOperationError => "GitOperationError",
            Self::ForgeError => "ForgeError",
            Self::ForgeUndecidableError => "ForgeUndecidableError",
            Self::ReleaseTransactionError => "ReleaseTransactionError",
            Self::BranchBindingError => "BranchBindingError",
            Self::BranchInvariantViolatedError => "BranchInvariantViolatedError",
            Self::WorkflowQueryError => "WorkflowQueryError",
            Self::WorkflowReleaseChangedError => "WorkflowReleaseChangedError",
            Self::WorkflowProtocolFailedError => "WorkflowProtocolFailedError",
            Self::WorkflowProtocolRefusedError => "WorkflowProtocolRefusedError",
            Self::WorkflowProtocolUnsupportedError => "WorkflowProtocolUnsupportedError",
            Self::InvalidTitleError => "InvalidTitleError",
            Self::UsageRecordError => "UsageRecordError",
            Self::ReviewLaunchRefusedError => "ReviewLaunchRefusedError",
            Self::HarnessRoleError => "HarnessRoleError",
            Self::UnknownHarnessError => "UnknownHarnessError",
            Self::ForgeKindUnregisteredError => "ForgeKindUnregisteredError",
            Self::CommandRenderError => "CommandRenderError",
            Self::CodexReviewRecoveryError => "CodexReviewRecoveryError",
        }
    }
    /// Return the inherited refusal code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::ControllerError => "CONTROLLER_ERROR",
            Self::RuntimeContainmentError => "RUNTIME_CONTAINMENT_VIOLATION",
            Self::RuntimeRootUnwritableError => "RUNTIME_ROOT_UNWRITABLE",
            Self::DirtyControllerSourceError => "DIRTY_CONTROLLER_SOURCE",
            Self::SourceSnapshotError => "SOURCE_SNAPSHOT_ERROR",
            Self::NotARepositoryError => "NOT_A_REPOSITORY",
            Self::UnmanagedRepositoryError => "UNMANAGED_REPOSITORY",
            Self::MalformedInstallationManifestError => "MALFORMED_INSTALLATION_MANIFEST",
            Self::WorkflowManagerUnavailableError => "WORKFLOW_MANAGER_UNAVAILABLE",
            Self::DriftedInstallationError => "DRIFTED_INSTALLATION",
            Self::UnsupportedWorkflowVersionError => "UNSUPPORTED_WORKFLOW_VERSION",
            Self::UnsupportedInstallProfileError => "UNSUPPORTED_INSTALL_PROFILE",
            Self::MissingWorkflowStateError => "MISSING_WORKFLOW_STATE",
            Self::MalformedWorkflowStateError => "MALFORMED_WORKFLOW_STATE",
            Self::UnknownPhaseError => "UNKNOWN_PHASE",
            Self::AmbiguousWorkItemError => "AMBIGUOUS_WORK_ITEM",
            Self::MalformedTargetRegistryError => "MALFORMED_TARGET_REGISTRY",
            Self::MissingCommandsDirectoryError => "MISSING_COMMANDS_DIRECTORY",
            Self::NoSupportedActionError => "NO_SUPPORTED_ACTION",
            Self::HumanGateError => "HUMAN_GATE",
            Self::WorkerLaunchError => "WORKER_LAUNCH_ERROR",
            Self::WorkerFailedError => "WORKER_FAILED",
            Self::WorkerInterruptedError => "WORKER_INTERRUPTED",
            Self::WorkerAmbiguousResultError => "WORKER_AMBIGUOUS_RESULT",
            Self::StaleJobRecordError => "STALE_JOB_RECORD",
            Self::UnreconcilableJobError => "UNRECONCILABLE_JOB",
            Self::GenerationHandoffPendingError => "GENERATION_HANDOFF_PENDING",
            Self::UserOnlyCommandError => "USER_ONLY_COMMAND",
            Self::LifecycleWorkerActiveError => "LIFECYCLE_WORKER_ACTIVE",
            Self::LifecycleWorkerUnverifiableError => "LIFECYCLE_WORKER_UNVERIFIABLE",
            Self::OwnedWorkDetachedError => "OWNED_WORK_DETACHED",
            Self::LifecycleLockError => "LIFECYCLE_LOCK_ERROR",
            Self::GitDirectoryUnresolvableError => "GIT_DIRECTORY_UNRESOLVABLE",
            Self::PendingJobReconciliationError => "PENDING_JOB_RECONCILIATION",
            Self::JobAbandonRefusedError => "JOB_ABANDON_REFUSED",
            Self::RoutingConfigError => "ROUTING_CONFIG_ERROR",
            Self::SettingsError => "SETTINGS_ERROR",
            Self::InvalidRepositoryPolicyError => "INVALID_REPOSITORY_POLICY",
            Self::GitOperationError => "GIT_OPERATION_FAILED",
            Self::ForgeError => "FORGE_ERROR",
            Self::ForgeUndecidableError => "FORGE_UNDECIDABLE",
            Self::ReleaseTransactionError => "RELEASE_TRANSACTION_REFUSED",
            Self::BranchBindingError => "BRANCH_BINDING_REFUSED",
            Self::BranchInvariantViolatedError => "BRANCH_INVARIANT_VIOLATED",
            Self::WorkflowQueryError => "WORKFLOW_QUERY_FAILED",
            Self::WorkflowReleaseChangedError => "WORKFLOW_RELEASE_CHANGED",
            Self::WorkflowProtocolFailedError => "WORKFLOW_PROTOCOL_FAILED",
            Self::WorkflowProtocolRefusedError => "WORKFLOW_PROTOCOL_FAILED",
            Self::WorkflowProtocolUnsupportedError => "WORKFLOW_PROTOCOL_UNSUPPORTED",
            Self::InvalidTitleError => "INVALID_TITLE",
            Self::UsageRecordError => "USAGE_RECORD_UNREADABLE",
            Self::ReviewLaunchRefusedError => "REVIEW_LAUNCH_REFUSED",
            Self::HarnessRoleError => "HARNESS_ROLE_UNSUPPORTED",
            Self::UnknownHarnessError => "HARNESS_UNKNOWN",
            Self::ForgeKindUnregisteredError => "FORGE_KIND_UNREGISTERED",
            Self::CommandRenderError => "COMMAND_RENDER_REFUSED",
            Self::CodexReviewRecoveryError => "CodexReviewRecoveryError",
        }
    }
    /// Return the Python base class, if any.
    pub const fn parent(self) -> Option<Self> {
        match self {
            Self::ControllerError => None,
            Self::RuntimeContainmentError => Some(Self::ControllerError),
            Self::RuntimeRootUnwritableError => Some(Self::ControllerError),
            Self::DirtyControllerSourceError => Some(Self::ControllerError),
            Self::SourceSnapshotError => Some(Self::ControllerError),
            Self::NotARepositoryError => Some(Self::ControllerError),
            Self::UnmanagedRepositoryError => Some(Self::ControllerError),
            Self::MalformedInstallationManifestError => Some(Self::ControllerError),
            Self::WorkflowManagerUnavailableError => Some(Self::ControllerError),
            Self::DriftedInstallationError => Some(Self::ControllerError),
            Self::UnsupportedWorkflowVersionError => Some(Self::ControllerError),
            Self::UnsupportedInstallProfileError => Some(Self::ControllerError),
            Self::MissingWorkflowStateError => Some(Self::ControllerError),
            Self::MalformedWorkflowStateError => Some(Self::ControllerError),
            Self::UnknownPhaseError => Some(Self::ControllerError),
            Self::AmbiguousWorkItemError => Some(Self::ControllerError),
            Self::MalformedTargetRegistryError => Some(Self::ControllerError),
            Self::MissingCommandsDirectoryError => Some(Self::ControllerError),
            Self::NoSupportedActionError => Some(Self::ControllerError),
            Self::HumanGateError => Some(Self::ControllerError),
            Self::WorkerLaunchError => Some(Self::ControllerError),
            Self::WorkerFailedError => Some(Self::ControllerError),
            Self::WorkerInterruptedError => Some(Self::ControllerError),
            Self::WorkerAmbiguousResultError => Some(Self::ControllerError),
            Self::StaleJobRecordError => Some(Self::ControllerError),
            Self::UnreconcilableJobError => Some(Self::ControllerError),
            Self::GenerationHandoffPendingError => Some(Self::ControllerError),
            Self::UserOnlyCommandError => Some(Self::ControllerError),
            Self::LifecycleWorkerActiveError => Some(Self::ControllerError),
            Self::LifecycleWorkerUnverifiableError => Some(Self::LifecycleWorkerActiveError),
            Self::OwnedWorkDetachedError => Some(Self::LifecycleWorkerActiveError),
            Self::LifecycleLockError => Some(Self::ControllerError),
            Self::GitDirectoryUnresolvableError => Some(Self::ControllerError),
            Self::PendingJobReconciliationError => Some(Self::ControllerError),
            Self::JobAbandonRefusedError => Some(Self::ControllerError),
            Self::RoutingConfigError => Some(Self::ControllerError),
            Self::SettingsError => Some(Self::ControllerError),
            Self::InvalidRepositoryPolicyError => Some(Self::ControllerError),
            Self::GitOperationError => Some(Self::ControllerError),
            Self::ForgeError => Some(Self::ControllerError),
            Self::ForgeUndecidableError => Some(Self::ForgeError),
            Self::ReleaseTransactionError => Some(Self::ControllerError),
            Self::BranchBindingError => Some(Self::ControllerError),
            Self::BranchInvariantViolatedError => Some(Self::ControllerError),
            Self::WorkflowQueryError => Some(Self::ControllerError),
            Self::WorkflowReleaseChangedError => Some(Self::ControllerError),
            Self::WorkflowProtocolFailedError => Some(Self::ControllerError),
            Self::WorkflowProtocolRefusedError => Some(Self::WorkflowProtocolFailedError),
            Self::WorkflowProtocolUnsupportedError => Some(Self::ControllerError),
            Self::InvalidTitleError => Some(Self::ControllerError),
            Self::UsageRecordError => Some(Self::ControllerError),
            Self::ReviewLaunchRefusedError => Some(Self::ControllerError),
            Self::HarnessRoleError => Some(Self::ControllerError),
            Self::UnknownHarnessError => Some(Self::ControllerError),
            Self::ForgeKindUnregisteredError => Some(Self::ControllerError),
            Self::CommandRenderError => Some(Self::ControllerError),
            Self::CodexReviewRecoveryError => Some(Self::ControllerError),
        }
    }
    /// Test whether this kind inherits from another.
    pub fn is_a(self, other: Self) -> bool {
        let mut current = Some(self);
        for _ in 0..ALL.len() {
            match current {
                Some(kind) if kind == other => return true,
                Some(kind) => current = kind.parent(),
                None => return false,
            }
        }
        false
    }
}

/// A Controller refusal with its message and evidence.
#[derive(Clone, Debug)]
pub struct ControllerError {
    pub kind: ErrorKind,
    pub message: String,
    pub evidence: Vec<(String, Value)>,
}

impl ControllerError {
    /// Create a refusal with empty evidence.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            evidence: Vec::new(),
        }
    }
    /// Replace the refusal evidence.
    pub fn with_evidence(mut self, evidence: Vec<(String, Value)>) -> Self {
        self.evidence = evidence;
        self
    }
    /// Return the refusal; `None` marks missing evidence, where Python raises `KeyError`.
    pub fn refusal(&self) -> Option<&Value> {
        self.evidence
            .iter()
            .find(|(key, _)| key == "refusal")
            .map(|(_, value)| value)
    }
}

impl std::fmt::Display for ControllerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ControllerError {}
