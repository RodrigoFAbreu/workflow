//! Port of `controller/managed_repo.py`: whether a repository may be driven at all.
//!
//! [`inspect`] takes the exit status of `workflow-manager verify` as the admission signal and reads
//! the release and the profile from the Manager's own installation record. It reads no command file
//! and no Workflow state.
//!
//! Workflow 2.5.1 and 2.6.0, which Python serves in legacy mode, are refused by name (D-031), so
//! every repository that is admitted speaks the orchestration protocol. The names of the supported
//! lines and of the measured releases stay: the refusals of other releases still show them.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, Timeout};
use workflow_core::pyfmt::conv::py_int_from_str;
use workflow_core::pyfmt::os::{path_text, py_is_file, py_join, py_normalize, py_realpath};
use workflow_core::pyfmt::os::{read_text, ReadTextFail};
use workflow_core::pyfmt::{
    decode_text_mode, int_of_digits, is_decimal, py_repr_list, py_repr_str, py_strip,
};
use workflow_core::pyjson::LoadsError;
use workflow_platform::process::Interrupts;

use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::{run, Call, Environment, Input};
use crate::gitrepo::{git_environ, program_environ, target, Work};
use crate::protocol::{self, Digests, Options, PROTOCOL_MAJOR, SCRIPT_KEY};
use crate::runtime::{evidence, Raised};
use crate::value::{loads, Value};
use crate::workflow_contract::{refuse_dropped_release, QueryError};

const MANIFEST_REL_PATH: &str = ".workflow-manager/installation.json";

/// The environment variable that names a `workflow-manager` outside `PATH`.
pub const MANAGER_ENV: &str = "WORKFLOW_CONTROLLER_WORKFLOW_MANAGER";

/// The `major.minor` lines of the releases before the protocol, sorted.
pub const SUPPORTED_WORKFLOW_LINES: [&str; 2] = ["2.5", "2.6"];
/// The releases that Python validated one by one, sorted. All of them are dropped here.
pub const VALIDATED_WORKFLOW_RELEASES: [&str; 2] = ["2.5.1", "2.6.0"];
/// The installation profiles that may be driven, sorted.
pub const SUPPORTED_PROFILES: [&str; 2] = ["full", "runtime"];
pub const REFERENCE_WORKFLOW_RELEASE: &str = "2.5.1";

/// What one run of the Manager answered, unparsed.
#[derive(Clone, Debug)]
pub struct ManagerRun {
    pub returncode: i32,
    pub stdout: String,
    pub stderr: String,
}

impl ManagerRun {
    /// The dict that the evidence of a refusal holds.
    pub fn value(&self) -> Value {
        Value::Dict(evidence(vec![
            ("returncode", Value::int(self.returncode.into())),
            ("stdout", text(&self.stdout)),
            ("stderr", text(&self.stderr)),
        ]))
    }
}

/// What a target's protocol script said of itself.
#[derive(Clone, Debug)]
pub struct TargetProtocol {
    pub version: String,
    pub release: String,
}

/// What [`inspect`] established about a target repository.
#[derive(Clone, Debug)]
pub struct ManagedRepository {
    /// The root that Git named, links resolved.
    pub root: PathBuf,
    /// The whole installation record.
    pub manifest: Value,
    pub workflow_version: String,
    pub profile: String,
    pub verify: ManagerRun,
    pub status: ManagerRun,
    /// `None` only with `drift`: no Workflow script runs then. The major is [`PROTOCOL_MAJOR`].
    pub target_protocol: Option<TargetProtocol>,
    /// The digests of the managed scripts that answered.
    pub script_digests: Option<Digests>,
    /// The action ids that `describe` lists.
    pub protocol_action_ids: Option<Vec<Value>>,
    /// Set only by [`inspect_for_resume`]: the refusal of `verify` or `status`.
    pub drift: Option<ControllerError>,
}

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn texts(values: &[&str]) -> Value {
    Value::List(values.iter().map(|value| text(*value)).collect())
}

fn shown_list(values: &[&str]) -> String {
    py_repr_list(&values.iter().map(|v| (*v).to_owned()).collect::<Vec<_>>())
}

fn refusal(kind: ErrorKind, message: String, items: Vec<(&str, Value)>) -> ControllerError {
    ControllerError::new(kind, message).with_evidence(evidence(items))
}

fn raised(error: Raised) -> QueryError {
    match error {
        Raised::Refusal(e) => QueryError::Refused(e),
        Raised::Exception(e) => QueryError::Raised(e),
    }
}

/// `subprocess.run(argv, capture_output=True, text=True)`.
fn run_text(argv: &[OsString], env: &Environment) -> Result<ManagerRun, GitError> {
    let done = run(&Call {
        argv,
        env,
        cwd: None,
        input: Input::Inherit,
        // No timeout: this one ends after a century.
        timeout: Timeout::Int(u64::MAX),
        is_the_users: false,
    })?;
    let decoded =
        |bytes: Vec<u8>| decode_text_mode(&bytes).map_err(|e| GitError::Decode(e, bytes.clone()));
    Ok(ManagerRun {
        returncode: done.status,
        stdout: decoded(done.stdout)?,
        stderr: decoded(done.stderr)?,
    })
}

/// The root of the Git repository that holds `path`.
pub fn resolve_repository_root(path: &Path) -> Result<PathBuf, Raised> {
    let path = py_normalize(path);
    if target::holds_every_git() {
        return Err(no_git_for(&path));
    }
    let argv: [OsString; 5] = [
        "git".into(),
        "-C".into(),
        path.clone().into(),
        "rev-parse".into(),
        "--show-toplevel".into(),
    ];
    let done = match run_text(&argv, &git_environ(Work::Read)) {
        Ok(done) => done,
        Err(e) if e.class_name() == "FileNotFoundError" => return Err(no_git_for(&path)),
        Err(e) => {
            let error = WorkflowError::builtin(e.class_name(), e.to_string());
            return Err(Raised::Exception(error));
        }
    };
    if done.returncode != 0 {
        let (shown, stderr) = (path_text(&path), py_strip(&done.stderr));
        let message =
            format!("{shown} is not a Git repository (or none of its parents is): {stderr}");
        return Err(not_a_repository(&path, message, stderr));
    }
    py_realpath(&py_normalize(Path::new(py_strip(&done.stdout)))).map_err(Raised::Exception)
}

fn not_a_repository(path: &Path, message: String, stderr: &str) -> Raised {
    let items = vec![
        ("path", text(path_text(path))),
        ("git_stderr", text(stderr)),
    ];
    Raised::Refusal(refusal(ErrorKind::NotARepositoryError, message, items))
}

/// The refusal where no Git may be asked: none is found outside `path`, or the working folder is gone.
fn no_git_for(path: &Path) -> Raised {
    if let Err(refusal) = refuse_a_gone_folder(path) {
        return Raised::Refusal(refusal);
    }
    let left_out = match left_out("git") {
        Ok(left_out) => left_out,
        Err(error) => return Raised::Exception(error),
    };
    let message = format!(
        "cannot tell whether {} is in a Git repository: git was not found on PATH outside that \
         folder{left_out}",
        path_text(path)
    );
    not_a_repository(path, message, "")
}

/// Refuses a relative `path` when the working folder is gone: nobody can say then which folders a program
/// must not come from.
pub(crate) fn refuse_a_gone_folder(path: &Path) -> Result<(), ControllerError> {
    if path.is_absolute() || std::env::current_dir().is_ok() {
        return Ok(());
    }
    let shown = path_text(path);
    let message =
        format!("{shown} is not a Git repository: the working folder does not exist any more");
    let items = vec![("path", text(shown)), ("git_stderr", text(""))];
    Err(refusal(ErrorKind::NotARepositoryError, message, items))
}

/// The installation record, with its `workflow_version` and `profile`.
struct Manifest {
    record: Value,
    workflow_version: String,
    profile: String,
}

fn read_manifest(root: &Path) -> Result<Manifest, Raised> {
    let path = py_join(root, Path::new(MANIFEST_REL_PATH));
    let shown = path_text(&path);
    if !py_is_file(&path) {
        let shown_root = path_text(root);
        let message =
            format!("{shown_root} has no {MANIFEST_REL_PATH} -- not a Workflow-managed repository");
        let items = vec![("root", text(shown_root)), ("manifest_path", text(shown))];
        return Err(Raised::Refusal(refusal(
            ErrorKind::UnmanagedRepositoryError,
            message,
            items,
        )));
    }
    let malformed = |problem: &str, more: Vec<(&str, Value)>| {
        let mut items = vec![("manifest_path", text(&shown))];
        items.extend(more);
        Raised::Refusal(refusal(
            ErrorKind::MalformedInstallationManifestError,
            format!("{shown} {problem}"),
            items,
        ))
    };
    let unreadable = |problem: String| {
        let message = format!("could not be read/parsed as JSON: {problem}");
        malformed(&message, vec![("error", text(problem))])
    };
    let raw = read_text(&path).map_err(|fail| match fail {
        ReadTextFail::Os(fail) => unreadable(fail.text(&path)),
        ReadTextFail::Decode(e) => unreadable(e.to_string()),
    })?;
    let record = match loads(&raw) {
        Ok(record) => record,
        Err(LoadsError::Decode(problem)) => return Err(unreadable(problem)),
        Err(e) => return Err(Raised::Exception(WorkflowError::from_loads_error(&e))),
    };
    if !matches!(record, Value::Dict(_)) {
        return Err(malformed("does not contain a JSON object", Vec::new()));
    }
    let schema_version = record.get("schema_version").unwrap_or(&Value::None);
    if *schema_version != Value::int(1) {
        let shown_version = schema_version.py_repr().map_err(Raised::Exception)?;
        let message = format!("declares schema_version={shown_version}, expected 1");
        let more = vec![("schema_version", schema_version.clone())];
        return Err(malformed(&message, more));
    }
    let Some(Value::Str(workflow_version)) = record.get("workflow_version") else {
        return Err(malformed("does not declare a workflow_version", Vec::new()));
    };
    let profile = match record.get("profile") {
        Some(Value::Str(profile)) if !profile.is_empty() => profile.clone(),
        _ => return Err(malformed("does not declare a profile", Vec::new())),
    };
    Ok(Manifest {
        workflow_version: workflow_version.clone(),
        profile,
        record,
    })
}

/// The `workflow_version` that the installation record declares now. No admission check.
pub fn installed_workflow_version(root: &Path) -> Result<String, Raised> {
    Ok(read_manifest(&py_normalize(root))?.workflow_version)
}

/// `shutil.which(program)`, outside the target.
fn which(program: &OsStr) -> Result<Option<OsString>, WorkflowError> {
    let path = Path::new(program);
    if program.as_encoded_bytes().contains(&b'/') {
        let usable = std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
            && workflow_core::sys_access::executable(path)?;
        return Ok(usable.then(|| program.to_owned()));
    }
    // A name that is not UTF-8 is in no directory that the shared search could be asked about.
    match program.to_str() {
        Some(name) => target::which(name),
        None => Ok(None),
    }
}

fn left_out(name: &str) -> Result<String, WorkflowError> {
    target::left_out(name, &target::target())
}

/// `--workflow-manager`, then [`MANAGER_ENV`], then `PATH`. The first source that names one is
/// final.
fn resolve_manager_bin(manager_bin: Option<&OsStr>) -> Result<OsString, Raised> {
    let unavailable = |message: String, items: Vec<(&str, Value)>| {
        Raised::Refusal(refusal(
            ErrorKind::WorkflowManagerUnavailableError,
            message,
            items,
        ))
    };
    let env_value = std::env::var_os(MANAGER_ENV);
    let named = match manager_bin.filter(|bin| !bin.is_empty()) {
        Some(bin) => Some((bin.to_owned(), "--workflow-manager")),
        None => env_value
            .filter(|value| !value.is_empty())
            .map(|value| (value, MANAGER_ENV)),
    };
    if let Some((requested, source)) = named {
        if let Some(found) = which(&requested).map_err(Raised::Exception)? {
            return Ok(found);
        }
        let requested = requested.to_string_lossy().into_owned();
        let shown = py_repr_str(&requested);
        let joined = if source == MANAGER_ENV { "=" } else { " " };
        let left_out = left_out(&requested).map_err(Raised::Exception)?;
        let message =
            format!("{source}{joined}{shown} does not resolve to an executable{left_out}");
        let items = vec![("source", text(source)), ("requested", text(requested))];
        return Err(unavailable(message, items));
    }
    let name = "workflow-manager";
    if let Some(found) = which(OsStr::new(name)).map_err(Raised::Exception)? {
        return Ok(found);
    }
    let left_out = left_out(name).map_err(Raised::Exception)?;
    Err({
        let message = format!(
            "no workflow-manager executable found: not passed via --workflow-manager, not set via \
             {MANAGER_ENV}, and shutil.which('workflow-manager') found nothing -- absence is never \
             treated as a clean installation{left_out}"
        );
        let items = vec![("source", text("PATH")), ("env_var", text(MANAGER_ENV))];
        unavailable(message, items)
    })
}

fn run_manager(manager: &OsStr, subcommand: &str, root: &Path) -> Result<ManagerRun, Raised> {
    let argv = [manager.to_owned(), subcommand.into(), root.into()];
    run_text(&argv, &program_environ()).map_err(|e| match e {
        GitError::Spawn(_) => {
            let manager = manager.to_string_lossy().into_owned();
            let root = path_text(root);
            let message = format!("{manager} {subcommand} {root} could not be run: {e}");
            let items = vec![
                ("manager_bin", text(manager)),
                ("subcommand", text(subcommand)),
                ("error", text(e.to_string())),
            ];
            Raised::Refusal(refusal(
                ErrorKind::WorkflowManagerUnavailableError,
                message,
                items,
            ))
        }
        e => Raised::Exception(WorkflowError::builtin(e.class_name(), e.to_string())),
    })
}

/// The `major.minor` of `^(\d+)\.(\d+)\.(\d+)$`: any decimal digits, and `$` also matches before a
/// final newline.
fn workflow_line(version: &str) -> Option<(&str, &str)> {
    let version = version.strip_suffix('\n').unwrap_or(version);
    let mut parts = version.split('.');
    let (major, minor, patch) = (parts.next()?, parts.next()?, parts.next()?);
    let number = |part: &str| !part.is_empty() && part.chars().all(is_decimal);
    (parts.next().is_none() && number(major) && number(minor) && number(patch))
        .then_some((major, minor))
}

/// `int(part)` of decimal digits, where all that is too large for `u128` compares as its maximum.
fn number(part: &str) -> Result<u128, WorkflowError> {
    // The limit on the length of an integer.
    py_int_from_str(part)?;
    let digits = int_of_digits(part).map_err(|e| WorkflowError::builtin("ValueError", e))?;
    let digits = digits.trim_start_matches('0');
    Ok(if digits.is_empty() {
        0
    } else {
        digits.parse().unwrap_or(u128::MAX)
    })
}

/// The refusal of a release that ships no protocol script and is not one of the dropped ones.
fn unsupported_version(version: &str, root: &Path) -> ControllerError {
    let root = path_text(root);
    let line = workflow_line(version).map(|(major, minor)| format!("{major}.{minor}"));
    let shown = py_repr_str(version);
    let lines = shown_list(&SUPPORTED_WORKFLOW_LINES);
    let releases = shown_list(&VALIDATED_WORKFLOW_RELEASES);
    let mut items = vec![
        ("root", text(&root)),
        ("observed_workflow_version", text(version)),
        ("supported_workflow_lines", texts(&SUPPORTED_WORKFLOW_LINES)),
    ];
    let reference = (
        "reference_workflow_release",
        text(REFERENCE_WORKFLOW_RELEASE),
    );
    let message = match line.filter(|line| SUPPORTED_WORKFLOW_LINES.contains(&line.as_str())) {
        None => {
            items.extend([reference, ("reason", text("outside_supported_line"))]);
            format!(
                "{root} runs Workflow {shown}, which is outside the Controller's supported lines \
                 {lines} (validated releases: {releases})"
            )
        }
        Some(line) => {
            items.extend([
                (
                    "validated_workflow_releases",
                    texts(&VALIDATED_WORKFLOW_RELEASES),
                ),
                reference,
                ("reason", text("unvalidated_release")),
            ]);
            format!(
                "{root} runs Workflow {shown}, which is in the Controller's supported line {} but \
                 has not been individually validated (validated releases: {releases})",
                py_repr_str(&line)
            )
        }
    };
    refusal(ErrorKind::UnsupportedWorkflowVersionError, message, items)
}

/// The version gate of a release that is not dropped: a protocol script in the installation record
/// and a `describe` that answers with protocol major 1.
fn check_protocol_admission(
    version: &str,
    root: &Path,
    record: &Value,
    interrupts: &Interrupts,
) -> Result<protocol::Identity, QueryError> {
    let shown_root = path_text(root);
    let shown = py_repr_str(version);
    let unsupported = |message: String, mut items: Vec<(&str, Value)>| {
        items.splice(
            0..0,
            [
                ("root", text(&shown_root)),
                ("observed_workflow_version", text(version)),
            ],
        );
        QueryError::Refused(refusal(
            ErrorKind::UnsupportedWorkflowVersionError,
            message,
            items,
        ))
    };
    let managed = record.get("managed").unwrap_or(&Value::None);
    if !protocol::protocol_script_listed(managed) {
        if let Some((major, minor)) = workflow_line(version) {
            let line = (
                number(major).map_err(QueryError::Raised)?,
                number(minor).map_err(QueryError::Raised)?,
            );
            // Newer than the last of `SUPPORTED_WORKFLOW_LINES`.
            if line > (2, 6) {
                let message = format!(
                    "{shown_root} runs Workflow {shown}, which is newer than the Controller's \
                     supported lines {} and does not list {SCRIPT_KEY} in its installation record, \
                     so it does not ship the orchestration protocol",
                    shown_list(&SUPPORTED_WORKFLOW_LINES)
                );
                let items = vec![
                    ("supported_workflow_lines", texts(&SUPPORTED_WORKFLOW_LINES)),
                    (
                        "validated_workflow_releases",
                        texts(&VALIDATED_WORKFLOW_RELEASES),
                    ),
                    (
                        "reference_workflow_release",
                        text(REFERENCE_WORKFLOW_RELEASE),
                    ),
                    ("reason", text("no_protocol")),
                ];
                return Err(unsupported(message, items));
            }
        }
        return Err(unsupported_version(version, root).into());
    }
    let identity = match protocol::identity(root, Options::new(interrupts)) {
        Ok(identity) => identity,
        Err(QueryError::Refused(e)) if e.kind.is_a(ErrorKind::WorkflowProtocolUnsupportedError) => {
            let message = format!(
                "{shown_root} runs Workflow {shown}, whose protocol is not one the Controller \
                 speaks (major {PROTOCOL_MAJOR}): {}",
                e.message
            );
            let items = vec![
                ("reason", text("unsupported_protocol_major")),
                ("protocol", Value::Dict(e.evidence)),
            ];
            return Err(unsupported(message, items));
        }
        Err(e) => return Err(e),
    };
    let majors = &identity.describe.supported_protocol_majors;
    if !majors.contains(&Value::int(PROTOCOL_MAJOR.into())) {
        let majors = Value::List(majors.clone());
        let message = format!(
            "{shown_root} runs Workflow {shown}, which supports protocol majors {}, not \
             {PROTOCOL_MAJOR}",
            majors.py_repr().map_err(QueryError::Raised)?
        );
        let items = vec![
            ("reason", text("unsupported_protocol_major")),
            ("supported_protocol_majors", majors),
        ];
        return Err(unsupported(message, items));
    }
    Ok(identity)
}

/// What [`admit`] could not turn into a repository.
enum Stop {
    /// `verify` or `status` failed.
    Drift(Box<Drift>),
    Other(QueryError),
}

struct Drift {
    root: PathBuf,
    verify: ManagerRun,
    status: ManagerRun,
    error: ControllerError,
}

impl From<Raised> for Stop {
    fn from(error: Raised) -> Self {
        Stop::Other(raised(error))
    }
}

impl From<QueryError> for Stop {
    fn from(error: QueryError) -> Self {
        Stop::Other(error)
    }
}

fn admit(
    path: &Path,
    manager_bin: Option<&OsStr>,
    interrupts: &Interrupts,
) -> Result<ManagedRepository, Stop> {
    let root = resolve_repository_root(path)?;
    let manifest = read_manifest(&root)?;
    let manager = resolve_manager_bin(manager_bin)?;

    let verify = run_manager(&manager, "verify", &root)?;
    let status = run_manager(&manager, "status", &root)?;
    if verify.returncode != 0 || status.returncode != 0 {
        let shown = path_text(&root);
        let message = format!(
            "{shown}'s Workflow installation failed verification (verify exit {}, status exit {})",
            verify.returncode, status.returncode
        );
        let items = vec![
            ("root", text(shown)),
            ("verify", verify.value()),
            ("status", status.value()),
        ];
        let error = refusal(ErrorKind::DriftedInstallationError, message, items);
        return Err(Stop::Drift(Box::new(Drift {
            root,
            verify,
            status,
            error,
        })));
    }

    let version = &manifest.workflow_version;
    refuse_dropped_release(version).map_err(QueryError::Refused)?;
    let identity = check_protocol_admission(version, &root, &manifest.record, interrupts)?;

    let profile = &manifest.profile;
    if !SUPPORTED_PROFILES.contains(&profile.as_str()) {
        let shown = path_text(&root);
        let message = format!(
            "{shown} runs Workflow {} with profile {}, which is not in the Controller's supported \
             profile set {}",
            py_repr_str(version),
            py_repr_str(profile),
            shown_list(&SUPPORTED_PROFILES)
        );
        let items = vec![
            ("root", text(shown)),
            ("observed_workflow_version", text(version)),
            ("observed_profile", text(profile)),
            ("supported_profiles", texts(&SUPPORTED_PROFILES)),
        ];
        let error = refusal(ErrorKind::UnsupportedInstallProfileError, message, items);
        return Err(Stop::Other(error.into()));
    }

    let capabilities = &identity.describe.capabilities;
    let action_ids = capabilities.iter().find(|(name, _)| name == "action_ids");
    let Some((_, action_ids)) = action_ids else {
        let error = WorkflowError::builtin("KeyError", "'action_ids'");
        return Err(Stop::Other(QueryError::Raised(error)));
    };
    Ok(ManagedRepository {
        target_protocol: Some(TargetProtocol {
            version: identity.describe.protocol_version.clone(),
            release: identity.release.clone(),
        }),
        protocol_action_ids: Some(action_ids.clone()),
        script_digests: Some(identity.digests),
        root,
        manifest: manifest.record,
        workflow_version: manifest.workflow_version,
        profile: manifest.profile,
        verify,
        status,
        drift: None,
    })
}

/// Admit the repository that holds `path`, or refuse at the first check that fails: a Git
/// repository, an installation record, a Manager, a clean `verify` and `status`, a release with
/// the protocol, a supported profile.
pub fn inspect(
    path: &Path,
    manager_bin: Option<&OsStr>,
    interrupts: &Interrupts,
) -> Result<ManagedRepository, QueryError> {
    admit(path, manager_bin, interrupts).map_err(|stop| match stop {
        Stop::Drift(drift) => drift.error.into(),
        Stop::Other(error) => error,
    })
}

/// [`inspect`], but a drifted installation gives a repository with that refusal in `drift`, so
/// that `resume` can end a pending job whose managed scripts changed. No Workflow script runs on
/// that path, and no release is checked: the caller raises `drift` for anything else.
pub fn inspect_for_resume(
    path: &Path,
    manager_bin: Option<&OsStr>,
    interrupts: &Interrupts,
) -> Result<ManagedRepository, QueryError> {
    let drift = match admit(path, manager_bin, interrupts) {
        Ok(repository) => return Ok(repository),
        Err(Stop::Other(error)) => return Err(error),
        Err(Stop::Drift(drift)) => *drift,
    };
    let Drift {
        root,
        verify,
        status,
        error,
    } = drift;
    let manifest = read_manifest(&root).map_err(raised)?;
    Ok(ManagedRepository {
        root,
        manifest: manifest.record,
        workflow_version: manifest.workflow_version,
        profile: manifest.profile,
        verify,
        status,
        target_protocol: None,
        script_digests: None,
        protocol_action_ids: None,
        drift: Some(error),
    })
}
