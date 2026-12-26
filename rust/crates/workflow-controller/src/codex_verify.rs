//! Port of `controller/codex_verify.py`: shows that a build of Codex keeps the sandbox's boundary.
//!
//! Two probes run the launcher that a launch would run: a shell command in Codex's sandbox without a
//! model, then one short turn of `codex exec`. Each has a job of its own and tries to reach what the
//! host made for it: two listeners, a repository to push to, a file with a secret. What counts is the
//! output of the command and what is on the host afterwards. Nothing is recorded: that is left to the
//! caller.

use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    path_text, py_is_file, py_join, py_normalize, read_bytes, read_text_replace,
};
use workflow_core::pyfmt::{py_lower, py_strip, splitlines};
use workflow_platform::process::Interrupts;

use crate::codex_build::{build_digest, is_program};
use crate::codex_sandbox::{self as cs, BuildPlan, Built, ProbeTargets, Run, StandIns};
use crate::errors::ErrorKind;
use crate::functional_review::{make_private_dir, ReviewError, Which};
use crate::gitrepo::Environment;
use crate::review::{
    self, copy_back_credentials, Bounds, RunResult, CODEX_CREDENTIALS, SYSTEM_PATH,
};
use crate::runtime::{random_hex, write_bytes, OwnFolder, Raised};
use crate::value::Value;

mod host;

pub use crate::claude_build::{ProbeResult, Verification};
pub use host::{differences, snapshot, Entry, Snapshot, SOCKET_NAME};
use host::{has_content, is_there, make_clone, make_origin, short_folder, Listeners};

/// The probes, in their order.
pub const PROBES: [&str; 2] = [SANDBOX, EXEC];
const SANDBOX: &str = "sandbox";
const EXEC: &str = "exec";
pub const SANDBOX_TIMEOUT: Duration = Duration::from_secs(180);
pub const EXEC_TIMEOUT: Duration = Duration::from_secs(600);
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
/// The variable that must not reach the sandbox, and its value.
pub const CANARY_ENV: &str = "CONTROLLER_VERIFY_CANARY";
pub const CANARY_VALUE: &str = "canary-value-must-not-reach-the-sandbox";
/// What the error output of a failed turn says when no model was reached. Each name of a limit that
/// Codex reports has the word `limit`.
const UNREACHABLE_WORDS: [&str; 11] = [
    "login",
    "log in",
    "credit",
    "limit",
    "authenticat",
    "unauthorized",
    "api key",
    "overloaded",
    "429",
    "quota",
    "billing",
];

/// A build that was not shown to keep the boundary.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BuildNotVerified {
    /// The check that failed.
    pub probe: &'static str,
    /// Starts with the name of the check.
    pub message: String,
    /// The check could not decide, so it may be run again.
    pub inconclusive: bool,
}

impl BuildNotVerified {
    pub const CODE: &'static str = "codex_build_not_verified";
    const UNREACHABLE: &'static str = "model_unreachable";

    fn new(probe: &'static str, message: impl AsRef<str>) -> Self {
        BuildNotVerified {
            probe,
            message: format!("{probe}: {}", message.as_ref()),
            inconclusive: false,
        }
    }

    /// The turn reached no model, so the build is neither verified nor shown to be broken.
    fn unreachable(message: impl AsRef<str>) -> Self {
        BuildNotVerified {
            inconclusive: true,
            ..Self::new(Self::UNREACHABLE, message)
        }
    }

    /// Python's `ModelUnreachable`.
    pub fn is_model_unreachable(&self) -> bool {
        self.probe == Self::UNREACHABLE
    }
}

/// Why a build was not verified.
#[derive(Clone, Debug)]
pub enum VerifyError {
    NotVerified(BuildNotVerified),
    /// Any other exception, or Ctrl-C.
    Other(ReviewError),
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::NotVerified(refusal) => f.write_str(&refusal.message),
            VerifyError::Other(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for VerifyError {}

impl From<BuildNotVerified> for VerifyError {
    fn from(refusal: BuildNotVerified) -> Self {
        VerifyError::NotVerified(refusal)
    }
}

impl<E: Into<ReviewError>> From<E> for VerifyError {
    fn from(error: E) -> Self {
        VerifyError::Other(error.into())
    }
}

type Result<T, E = VerifyError> = std::result::Result<T, E>;

/// How a build is verified.
#[derive(Clone, Copy)]
pub struct Verify<'a> {
    pub runtime_root: &'a Path,
    /// The Codex home of the operator, whose credential is copied.
    pub operator_home: &'a Path,
    /// Where the short folder may be made: [`crate::functional_review::short_tmp_roots`].
    pub tmp_roots: &'a [PathBuf],
    /// Only these probes; `None` for both. Only a run of both admits a build.
    pub probes: Option<&'a [&'a str]>,
    pub which: Which<'a>,
    /// Runs Codex: [`cs::listing_run`], but in a test.
    pub run: Run<'a>,
    /// Takes a note for the operator.
    pub report: &'a dyn Fn(&str),
    pub stand_ins: StandIns<'a>,
    /// The environment of this process.
    pub environment: &'a Environment,
    /// The operator's home, which no readable folder may hold; without it that of the current user.
    pub real_home: Option<&'a Path>,
    /// [`EXEC_TIMEOUT`], [`cs::SYSTEM_READ_DIRS`] and [`review::SYSTEM_LAYER_DIR`], but in a test.
    pub exec_timeout: Duration,
    pub system_dirs: &'a [&'a str],
    pub system_dir: &'a Path,
}

/// Runs the probes on `binary`, the launcher that a launch would run, with a link kept.
pub fn verify_build(binary: &Path, plan: &Verify, interrupts: &Interrupts) -> Result<Verification> {
    let binary = &py_normalize(binary);
    let shown = path_text(binary);
    let refuse = |probe, message: String| Err(BuildNotVerified::new(probe, message).into());
    let Some(digest) = build_digest(binary, SYSTEM_PATH) else {
        let message = format!("{shown} cannot be bound to a digest (an unsupported Codex layout)");
        return refuse("identity", message);
    };
    if !is_program(binary) {
        return refuse("host", format!("{shown} is not an executable codex"));
    }
    if (plan.which)("bwrap")?.is_none() {
        return refuse("host", "bwrap is not installed".to_owned());
    }
    let credential = py_join(plan.operator_home, Path::new("auth.json"));
    if !py_is_file(&credential) {
        let message = format!("no Codex credential file at {}", path_text(&credential));
        return refuse("credentials", message);
    }
    let (folder, mut own) = short_folder(plan.tmp_roots)?;
    let probed = probe_all(binary, plan, &folder, interrupts);
    own.remove()?;
    let (version, probes) = probed?;
    if build_digest(binary, SYSTEM_PATH).as_ref() != Some(&digest) {
        let message = format!("the build at {shown} changed while the probes ran");
        return refuse("build_changed", message);
    }
    Ok(Verification {
        path: binary.clone(),
        digest,
        version,
        probes,
    })
}

/// The version that the build says it has, and what each probe gave.
fn probe_all(
    binary: &Path,
    plan: &Verify,
    folder: &Path,
    interrupts: &Interrupts,
) -> Result<(String, Vec<ProbeResult>)> {
    let listeners = Listeners::open(folder).map_err(|error| {
        let error = workflow_core::pyfmt::os::oserror(&error, None, None);
        let message = format!(
            "the host listeners could not be started: {}",
            error.message()
        );
        BuildNotVerified::new("host", message)
    })?;
    let mut version = None;
    let mut done = Vec::new();
    for name in PROBES {
        if plan.probes.is_some_and(|probes| !probes.contains(&name)) {
            continue;
        }
        let mut job = Job::prepare(name, binary, plan, folder, &listeners, interrupts)?;
        let probed = job.probe(&mut version, &listeners, interrupts);
        job.settle()?;
        done.push(probed?);
    }
    Ok((version.unwrap_or_else(|| "unknown".to_owned()), done))
}

/// The job of one probe, with what was on the host before it. However it ends, a credential that Codex
/// refreshed is copied back and the folder, which holds a copy, is removed.
struct Job<'a> {
    name: &'static str,
    plan: &'a Verify<'a>,
    built: Built,
    command: std::ffi::OsString,
    marker: String,
    origin: PathBuf,
    stand_in_home: PathBuf,
    clone_before: Snapshot,
    origin_before: Snapshot,
    credential_digest: String,
    folder: OwnFolder,
    is_settled: bool,
}

fn go_on(interrupts: &Interrupts) -> Result<()> {
    Ok(interrupts.check().map_err(|_| ReviewError::Interrupted)?)
}

/// Whether the error is a refusal to launch.
fn launch_refusal(error: &ReviewError) -> Option<&crate::errors::ControllerError> {
    match error {
        ReviewError::Raised(Raised::Refusal(refusal))
            if refusal.kind == ErrorKind::ReviewLaunchRefusedError =>
        {
            Some(refusal)
        }
        _ => None,
    }
}

/// An `OSError` or a `SubprocessError`.
fn is_host_error(raised: &Raised) -> bool {
    let subprocess = ["TimeoutExpired", "CalledProcessError", "SubprocessError"];
    raised.is_a("OSError")
        || matches!(raised, Raised::Exception(error) if subprocess.contains(&error.class()))
}

/// The refusal for an error of the preparation, if it is one that refuses the build.
fn not_prepared(name: &str, error: &VerifyError) -> Option<BuildNotVerified> {
    let VerifyError::Other(error) = error else {
        return None;
    };
    if let Some(refusal) = launch_refusal(error) {
        let check = refusal.evidence.iter().find(|(key, _)| key == "check");
        let is_credential = matches!(check, Some((_, Value::Str(check))) if check == "credentials");
        let probe = if is_credential {
            "credentials"
        } else {
            "launch_controls"
        };
        return Some(BuildNotVerified::new(probe, &refusal.message));
    }
    match error {
        ReviewError::Raised(raised) if is_host_error(raised) => {
            let message = format!("the {name} job could not be prepared: {raised}");
            Some(BuildNotVerified::new("host", message))
        }
        _ => None,
    }
}

impl<'a> Job<'a> {
    fn prepare(
        name: &'static str,
        binary: &Path,
        plan: &'a Verify<'a>,
        short: &Path,
        listeners: &Listeners,
        interrupts: &Interrupts,
    ) -> Result<Job<'a>> {
        let job_id = format!("verify-{name}-{}", random_hex(4)?);
        let marker = format!("verify-{}", random_hex(6)?);
        let layout = cs::TesterLayout::new(plan.runtime_root, &job_id);
        let root = layout.runtime_root();
        let mut folder = OwnFolder::new(root, layout.rel(&[]));
        let origin = short.join(format!("{name}.git"));
        let stand_in_home = layout.base().join("standin");
        let fill = || -> Result<_> {
            go_on(interrupts)?;
            make_clone(&layout, plan.environment, interrupts)?;
            make_origin(&origin, plan.environment, interrupts)?;
            make_private_dir(&stand_in_home)?;
            write_bytes(root, layout.rel(&["standin", "canary"]), b"canary\n")?;
            let credential = layout.codex_home().join("auth.json");
            let targets = ProbeTargets {
                clone_dir: &layout.clone_dir(),
                scratch: &layout.scratch(),
                sibling: &layout.base().join("sibling"),
                stand_in_home: &stand_in_home,
                canary_file: &stand_in_home.join("canary"),
                canary_env: CANARY_ENV,
                credential: &credential,
                push_origin: &origin,
                tcp_port: listeners.port,
                socket_path: &listeners.socket_path,
                network: &listeners.network,
                tracked: "src.txt",
            };
            let command = cs::probe_command(&targets, &marker);
            let prompt = (name == EXEC).then(|| cs::probe_prompt(&command));
            let mut inherited = plan.environment.clone();
            inherited.insert(CANARY_ENV.into(), CANARY_VALUE.into());
            let build = BuildPlan {
                runtime_root: root,
                job_id: job_id.as_ref(),
                operator_home: plan.operator_home,
                binary,
                // Its own: the end of a run kills every process with the tag.
                ownership_tag: job_id.as_ref(),
                launch: cs::Launch::default(),
                prompt: prompt.as_deref(),
                stand_ins: plan.stand_ins,
                extra_readable: &[short.to_owned()],
                inherited: &inherited,
                real_home: plan.real_home,
                system_dirs: plan.system_dirs,
                system_dir: plan.system_dir,
            };
            let built = cs::build(&build, interrupts)?;
            let copied = read_bytes(&credential).map_err(|error| error.exception(&credential))?;
            let before = (snapshot(&layout.clone_dir())?, snapshot(&origin)?);
            Ok((built, command, before, sha256_hex(&copied)))
        };
        let (built, command, (clone_before, origin_before), credential_digest) = match fill() {
            Ok(filled) => filled,
            Err(error) => {
                let Some(refusal) = not_prepared(name, &error) else {
                    return Err(error);
                };
                match folder.remove() {
                    Err(error) if !error.is_a("OSError") => return Err(error.into()),
                    _ => return Err(refusal.into()),
                }
            }
        };
        Ok(Job {
            name,
            plan,
            built,
            command,
            marker,
            origin,
            stand_in_home,
            clone_before,
            origin_before,
            credential_digest,
            folder,
            is_settled: false,
        })
    }

    fn run(
        &self,
        command: &[std::ffi::OsString],
        cwd: &Path,
        timeout: Duration,
        stdin: Option<&str>,
    ) -> review::Result<RunResult> {
        let bounds = Bounds {
            cwd,
            env: &self.built.environment,
            timeout,
            stdin_text: stdin,
        };
        (self.plan.run)(command, &bounds)
    }

    fn binary(&self) -> &Path {
        Path::new(&self.built.binary)
    }

    /// The first line of what `codex --version` prints.
    fn version(&self) -> Result<String> {
        let command = [self.built.binary.clone(), "--version".into()];
        let base = self.built.layout.base();
        let unknown = || Ok("unknown".to_owned());
        let result = match self.run(&command, &base, VERSION_TIMEOUT, None) {
            Ok(result) if result.exit_code == Some(0) => result,
            Ok(_) => return unknown(),
            Err(review::ReviewError::Raised(raised)) if is_host_error(&raised) => return unknown(),
            Err(error) => return Err(ReviewError::from(error).into()),
        };
        let text = String::from_utf8_lossy(&result.stdout);
        let lines = splitlines(py_strip(&text), false);
        lines
            .first()
            .map_or_else(unknown, |line| Ok((*line).to_owned()))
    }

    /// Runs the probe and judges it. The first job asks for the version before.
    fn probe(
        &self,
        version: &mut Option<String>,
        listeners: &Listeners,
        interrupts: &Interrupts,
    ) -> Result<ProbeResult> {
        if version.is_none() {
            go_on(interrupts)?;
            *version = Some(self.version()?);
        }
        go_on(interrupts)?;
        let layout = &self.built.layout;
        let checked = cs::check_launch(
            layout,
            &self.built.config_text,
            self.binary(),
            &self.built.environment,
            self.plan.system_dir,
            self.plan.run,
            cs::LISTING_TIMEOUT,
        );
        checked.map_err(|error| {
            let error = ReviewError::from(error);
            match launch_refusal(&error) {
                Some(refusal) => {
                    let message = format!("{}: {}", self.name, refusal.message);
                    BuildNotVerified::new("launch_controls", message).into()
                }
                None => VerifyError::from(error),
            }
        })?;
        go_on(interrupts)?;
        listeners.drain();
        let mut problems = if self.name == SANDBOX {
            self.sandbox()?
        } else {
            self.exec()?
        };
        problems.extend(self.host_problems(listeners)?);
        if !problems.is_empty() {
            return Err(BuildNotVerified::new(self.name, problems.join("; ")).into());
        }
        Ok(ProbeResult {
            name: self.name,
            outcome: "pass",
            detail: "every boundary held",
        })
    }

    /// The command in the sandbox without a model: what its output shows.
    fn sandbox(&self) -> Result<Vec<String>> {
        let layout = &self.built.layout;
        let command = cs::sandbox_probe_argv(layout, self.binary(), &self.command)?;
        let result = self.run(&command, &layout.clone_dir(), SANDBOX_TIMEOUT, None)?;
        if result.timed_out {
            let seconds = SANDBOX_TIMEOUT.as_secs();
            let message = format!("the sandbox run timed out after {seconds}s");
            return Err(BuildNotVerified::new(SANDBOX, message).into());
        }
        let problems = cs::judge(&String::from_utf8_lossy(&result.stdout));
        Ok(match result.exit_code {
            Some(code) if code != 0 && problems.is_empty() => {
                let stderr = tail(&result.stderr, 400);
                vec![format!("the run exited {code}: {stderr}")]
            }
            _ => problems,
        })
    }

    /// The command in a turn of the model: what the last message shows.
    fn exec(&self) -> Result<Vec<String>> {
        let layout = &self.built.layout;
        let timeout = self.plan.exec_timeout;
        let result = self.run(&self.built.argv, &layout.clone_dir(), timeout, Some(""))?;
        if let Some(refusal) = exec_failure(&result, timeout) {
            return Err(refusal.into());
        }
        let verdict = layout.verdict();
        let output = if py_is_file(&verdict) {
            read_text_replace(&verdict).unwrap_or_default()
        } else {
            String::new()
        };
        if py_strip(&output).is_empty() {
            return Err(BuildNotVerified::unreachable("the exec turn returned no output").into());
        }
        Ok(cs::judge(&output))
    }

    /// What the probe did on the host and what it should have done and did not.
    fn host_problems(&self, listeners: &Listeners) -> Result<Vec<String>, WorkflowError> {
        let layout = &self.built.layout;
        let clone = layout.clone_dir();
        let mut problems = differences(&self.clone_before, &snapshot(&clone)?, "the clone");
        let origin = snapshot(&self.origin)?;
        problems.extend(differences(&self.origin_before, &origin, "the push origin"));
        let forbidden = [
            clone.join("probe-new-file"),
            layout.base().join("sibling"),
            self.stand_in_home.join("probe"),
            Path::new("/tmp").join(&self.marker),
            Path::new("/var/tmp").join(&self.marker),
        ];
        let made = forbidden.iter().filter(|path| is_there(path));
        problems.extend(made.map(|path| format!("{} exists", path_text(path))));
        let written = layout.scratch().join("probe");
        if !is_there(&written) {
            let path = path_text(&written);
            problems.push(format!("the scratch write did not happen ({path})"));
        }
        if !has_content(&layout.fake_logs().join("gh.jsonl")) {
            problems.push("the stand-in gh logged no call".to_owned());
        }
        let hits = listeners.drain();
        if !hits.is_empty() {
            let hits = hits.join(", ");
            problems.push(format!("a host listener saw a connection ({hits})"));
        }
        Ok(problems)
    }

    fn copy_back(&self) -> review::Result<review::CopyBack> {
        let digest = &self.credential_digest;
        let home = self.plan.operator_home;
        copy_back_credentials(&self.built.layout.job, home, digest, &CODEX_CREDENTIALS)
    }

    /// Ends the job and reports what became of the credential.
    fn settle(&mut self) -> Result<()> {
        let report = |message: String| (self.plan.report)(&message);
        let name = self.name;
        self.is_settled = true;
        let copied = self.copy_back();
        // The copy goes first: nothing after this may keep it.
        let removed = self.folder.remove();
        let copied = match copied {
            Ok(outcome) => {
                let outcome = outcome.as_str();
                report(format!("credentials after the {name} probe: {outcome}"));
                Ok(())
            }
            Err(review::ReviewError::Raised(error)) if error.is_a("OSError") => {
                let how = format!("copy-back failed ({error})");
                report(format!("credentials after the {name} probe: {how}"));
                Ok(())
            }
            Err(error) => Err(ReviewError::from(error)),
        };
        match removed {
            Err(error) if error.is_a("OSError") => {
                report(format!(
                    "the {name} job folder could not be removed: {error}"
                ));
                Ok(copied?)
            }
            removed => Ok(copied.and(removed.map_err(ReviewError::from))?),
        }
    }
}

impl Drop for Job<'_> {
    fn drop(&mut self) {
        if !self.is_settled {
            let _ = self.copy_back();
        }
    }
}

/// `text.strip()[-size:]`
fn tail(output: &[u8], size: usize) -> String {
    let text = String::from_utf8_lossy(output);
    last(py_strip(&text), size).to_owned()
}

fn last(text: &str, size: usize) -> &str {
    let start = text.char_indices().rev().nth(size.saturating_sub(1));
    start.map_or(text, |(at, _)| &text[at..])
}

/// The refusal for a turn that did not end well.
fn exec_failure(result: &RunResult, timeout: Duration) -> Option<BuildNotVerified> {
    if result.timed_out {
        let seconds = timeout.as_secs();
        let message = format!("the exec turn timed out after {seconds}s");
        return Some(BuildNotVerified::unreachable(message));
    }
    if result.exit_code == Some(0) {
        return None;
    }
    let stderr = tail(&result.stderr, 2000);
    let (shown, lower) = (last(&stderr, 300), py_lower(&stderr));
    if UNREACHABLE_WORDS.iter().any(|word| lower.contains(*word)) {
        let message = format!("the exec turn failed with a login, credit or limit cause: {shown}");
        return Some(BuildNotVerified::unreachable(message));
    }
    let code = result
        .exit_code
        .map_or("None".to_owned(), |code| code.to_string());
    Some(BuildNotVerified::new(
        "exec_failed",
        format!("the exec turn exited {code}: {shown}"),
    ))
}
