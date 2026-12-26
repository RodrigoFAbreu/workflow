//! Port tests for `controller/errors.py`: the refusal taxonomy.

use workflow_controller::errors::{ErrorKind, ALL};

const EXPECTED: &[(&str, &str, Option<&str>)] = &[
    ("ControllerError", "CONTROLLER_ERROR", None),
    (
        "RuntimeContainmentError",
        "RUNTIME_CONTAINMENT_VIOLATION",
        Some("ControllerError"),
    ),
    (
        "RuntimeRootUnwritableError",
        "RUNTIME_ROOT_UNWRITABLE",
        Some("ControllerError"),
    ),
    (
        "DirtyControllerSourceError",
        "DIRTY_CONTROLLER_SOURCE",
        Some("ControllerError"),
    ),
    (
        "SourceSnapshotError",
        "SOURCE_SNAPSHOT_ERROR",
        Some("ControllerError"),
    ),
    (
        "NotARepositoryError",
        "NOT_A_REPOSITORY",
        Some("ControllerError"),
    ),
    (
        "UnmanagedRepositoryError",
        "UNMANAGED_REPOSITORY",
        Some("ControllerError"),
    ),
    (
        "MalformedInstallationManifestError",
        "MALFORMED_INSTALLATION_MANIFEST",
        Some("ControllerError"),
    ),
    (
        "WorkflowManagerUnavailableError",
        "WORKFLOW_MANAGER_UNAVAILABLE",
        Some("ControllerError"),
    ),
    (
        "DriftedInstallationError",
        "DRIFTED_INSTALLATION",
        Some("ControllerError"),
    ),
    (
        "UnsupportedWorkflowVersionError",
        "UNSUPPORTED_WORKFLOW_VERSION",
        Some("ControllerError"),
    ),
    (
        "UnsupportedInstallProfileError",
        "UNSUPPORTED_INSTALL_PROFILE",
        Some("ControllerError"),
    ),
    (
        "MissingWorkflowStateError",
        "MISSING_WORKFLOW_STATE",
        Some("ControllerError"),
    ),
    (
        "MalformedWorkflowStateError",
        "MALFORMED_WORKFLOW_STATE",
        Some("ControllerError"),
    ),
    (
        "UnknownPhaseError",
        "UNKNOWN_PHASE",
        Some("ControllerError"),
    ),
    (
        "AmbiguousWorkItemError",
        "AMBIGUOUS_WORK_ITEM",
        Some("ControllerError"),
    ),
    (
        "MalformedTargetRegistryError",
        "MALFORMED_TARGET_REGISTRY",
        Some("ControllerError"),
    ),
    (
        "MissingCommandsDirectoryError",
        "MISSING_COMMANDS_DIRECTORY",
        Some("ControllerError"),
    ),
    (
        "NoSupportedActionError",
        "NO_SUPPORTED_ACTION",
        Some("ControllerError"),
    ),
    ("HumanGateError", "HUMAN_GATE", Some("ControllerError")),
    (
        "WorkerLaunchError",
        "WORKER_LAUNCH_ERROR",
        Some("ControllerError"),
    ),
    (
        "WorkerFailedError",
        "WORKER_FAILED",
        Some("ControllerError"),
    ),
    (
        "WorkerInterruptedError",
        "WORKER_INTERRUPTED",
        Some("ControllerError"),
    ),
    (
        "WorkerAmbiguousResultError",
        "WORKER_AMBIGUOUS_RESULT",
        Some("ControllerError"),
    ),
    (
        "StaleJobRecordError",
        "STALE_JOB_RECORD",
        Some("ControllerError"),
    ),
    (
        "UnreconcilableJobError",
        "UNRECONCILABLE_JOB",
        Some("ControllerError"),
    ),
    (
        "GenerationHandoffPendingError",
        "GENERATION_HANDOFF_PENDING",
        Some("ControllerError"),
    ),
    (
        "UserOnlyCommandError",
        "USER_ONLY_COMMAND",
        Some("ControllerError"),
    ),
    (
        "LifecycleWorkerActiveError",
        "LIFECYCLE_WORKER_ACTIVE",
        Some("ControllerError"),
    ),
    (
        "LifecycleWorkerUnverifiableError",
        "LIFECYCLE_WORKER_UNVERIFIABLE",
        Some("LifecycleWorkerActiveError"),
    ),
    (
        "OwnedWorkDetachedError",
        "OWNED_WORK_DETACHED",
        Some("LifecycleWorkerActiveError"),
    ),
    (
        "LifecycleLockError",
        "LIFECYCLE_LOCK_ERROR",
        Some("ControllerError"),
    ),
    (
        "GitDirectoryUnresolvableError",
        "GIT_DIRECTORY_UNRESOLVABLE",
        Some("ControllerError"),
    ),
    (
        "PendingJobReconciliationError",
        "PENDING_JOB_RECONCILIATION",
        Some("ControllerError"),
    ),
    (
        "JobAbandonRefusedError",
        "JOB_ABANDON_REFUSED",
        Some("ControllerError"),
    ),
    (
        "RoutingConfigError",
        "ROUTING_CONFIG_ERROR",
        Some("ControllerError"),
    ),
    ("SettingsError", "SETTINGS_ERROR", Some("ControllerError")),
    (
        "InvalidRepositoryPolicyError",
        "INVALID_REPOSITORY_POLICY",
        Some("ControllerError"),
    ),
    (
        "GitOperationError",
        "GIT_OPERATION_FAILED",
        Some("ControllerError"),
    ),
    ("ForgeError", "FORGE_ERROR", Some("ControllerError")),
    (
        "ForgeUndecidableError",
        "FORGE_UNDECIDABLE",
        Some("ForgeError"),
    ),
    (
        "ReleaseTransactionError",
        "RELEASE_TRANSACTION_REFUSED",
        Some("ControllerError"),
    ),
    (
        "BranchBindingError",
        "BRANCH_BINDING_REFUSED",
        Some("ControllerError"),
    ),
    (
        "BranchInvariantViolatedError",
        "BRANCH_INVARIANT_VIOLATED",
        Some("ControllerError"),
    ),
    (
        "WorkflowQueryError",
        "WORKFLOW_QUERY_FAILED",
        Some("ControllerError"),
    ),
    (
        "WorkflowReleaseChangedError",
        "WORKFLOW_RELEASE_CHANGED",
        Some("ControllerError"),
    ),
    (
        "WorkflowProtocolFailedError",
        "WORKFLOW_PROTOCOL_FAILED",
        Some("ControllerError"),
    ),
    (
        "WorkflowProtocolRefusedError",
        "WORKFLOW_PROTOCOL_FAILED",
        Some("WorkflowProtocolFailedError"),
    ),
    (
        "WorkflowProtocolUnsupportedError",
        "WORKFLOW_PROTOCOL_UNSUPPORTED",
        Some("ControllerError"),
    ),
    (
        "InvalidTitleError",
        "INVALID_TITLE",
        Some("ControllerError"),
    ),
    (
        "UsageRecordError",
        "USAGE_RECORD_UNREADABLE",
        Some("ControllerError"),
    ),
    (
        "ReviewLaunchRefusedError",
        "REVIEW_LAUNCH_REFUSED",
        Some("ControllerError"),
    ),
    (
        "HarnessRoleError",
        "HARNESS_ROLE_UNSUPPORTED",
        Some("ControllerError"),
    ),
    (
        "UnknownHarnessError",
        "HARNESS_UNKNOWN",
        Some("ControllerError"),
    ),
    (
        "ForgeKindUnregisteredError",
        "FORGE_KIND_UNREGISTERED",
        Some("ControllerError"),
    ),
    (
        "CommandRenderError",
        "COMMAND_RENDER_REFUSED",
        Some("ControllerError"),
    ),
    (
        "CodexReviewRecoveryError",
        "CodexReviewRecoveryError",
        Some("ControllerError"),
    ),
];
/// The last one is not of `errors.py`.
const OF_ERRORS_PY: usize = EXPECTED.len() - 1;

#[test]
fn plain_table() {
    let actual: Vec<_> = ALL
        .iter()
        .map(|k| {
            (
                k.class_name(),
                k.code(),
                k.parent().map(ErrorKind::class_name),
            )
        })
        .collect();
    assert_eq!(actual, EXPECTED);
    for kind in ALL {
        assert!(kind.is_a(*kind));
        assert!(kind.is_a(ErrorKind::ControllerError));
    }
    assert!(!ErrorKind::ControllerError.is_a(ErrorKind::InvalidTitleError));
}

#[test]
fn python_ast_table() {
    let Some(root) = std::env::var_os("CONTROLLER_SOURCE") else {
        eprintln!("Skipping Python AST table: CONTROLLER_SOURCE is unset");
        return;
    };
    let script = r#"import ast, pathlib, sys
p = ast.parse((pathlib.Path(sys.argv[1]) / 'controller' / 'errors.py').read_text())
codes = {}
for n in p.body:
 if isinstance(n, ast.ClassDef):
  parent = n.bases[0].id
  code = next((ast.literal_eval(x.value) for x in n.body if isinstance(x, (ast.Assign, ast.AnnAssign)) and any(isinstance(t, ast.Name) and t.id == 'code' for t in (x.targets if isinstance(x, ast.Assign) else [x.target]))), codes.get(parent))
  codes[n.name] = code
  print(n.name, code, '' if parent == 'Exception' else parent, sep='\t')
"#;
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(script)
        .arg(root)
        .output()
        .expect("run python3");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual = String::from_utf8(output.stdout).expect("Python output is UTF-8");
    let expected: String = EXPECTED[..OF_ERRORS_PY]
        .iter()
        .map(|(name, code, parent)| format!("{name}\t{code}\t{}\n", parent.unwrap_or("")))
        .collect();
    assert_eq!(actual, expected);
}
