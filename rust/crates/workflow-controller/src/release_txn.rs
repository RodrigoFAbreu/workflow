//! Port of `controller/release_txn.py`: the release transaction.
//!
//! A repository whose committed policy enables `release` publishes a release exactly when a trunk
//! commit carries a version that has none yet. [`classify`] decides what a trunk commit calls for:
//! its version against the release tags in its own history, never against the previous push.
//! [`publish`] carries out a publishing classification: it tags after the validation, publishes, or
//! resumes an interrupted publication at the tag's own commit.
//!
//! No record of its own is kept. The remote tag and the release are the durable state, so the order
//! of the writes is what lets a stopped publication resume: the built artifacts are verified, the
//! tag is created and pushed, the pushed tag is read again, the release is created or its draft
//! completed, and the published release is read again and verified.
//!
//! Git goes through `gitrepo` and GitHub through `forge`, so nothing here can force, move or delete
//! a tag or a release. A read that cannot be decided refuses.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitError, GitOutput, SpawnError, Timeout};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    mkdir_plain, oserror, path_text, py_is_file, py_join, py_name, read_bytes, scandir_names,
    str_units, write_bytes,
};
use workflow_core::pyfmt::{
    decode_utf8_strict, is_space, py_repr_code_points, py_repr_list, py_repr_str, py_strip,
    splitlines,
};
use workflow_core::temp::{SystemTempRoot, TempRoot};

use crate::conventional_commit;
use crate::errors::{ControllerError, ErrorKind};
use crate::forge::{Forge, Release};
use crate::gitrepo::subprocess::{run, Call, Input};
use crate::gitrepo::{self, policy_environ, GitRepoError, Runner};
use crate::release_notes::{self, Refusal, Resolution};
use crate::repo_policy::{
    self, Command, RepositoryPolicy, Table, VersionKey, POLICY_PATH, TRIGGER_CONVENTIONAL_COMMIT,
};
use crate::runtime::{self, Raised};
use crate::value::Value;
use crate::version::value_error;

/// What a function of this module raises: a `ReleaseTransactionError`, a refusal of the policy, Git
/// or GitHub boundary, or another Python exception that the module lets through.
pub use crate::gitrepo::GitRepoError as ReleaseError;

type Res<T> = Result<T, ReleaseError>;

// The states, in the order in which they are decided.
/// `conventional_commit` only: a commit since the base tag whose subject neither the change types
/// nor an override classifies. It never counts as a patch.
pub const INVALID_SUBJECT: &str = "INVALID_SUBJECT";
pub const COLLISION_TAG_ELSEWHERE: &str = "COLLISION_TAG_ELSEWHERE";
pub const ABANDONED_VERSION: &str = "ABANDONED_VERSION";
pub const ABANDONED_TAG_INCONSISTENT: &str = "ABANDONED_TAG_INCONSISTENT";
pub const ALREADY_RELEASED: &str = "ALREADY_RELEASED";
pub const RELEASE_MISMATCH: &str = "RELEASE_MISMATCH";
pub const NO_CHANGE: &str = "NO_CHANGE";
pub const COLLISION_RELEASE_WITHOUT_TAG: &str = "COLLISION_RELEASE_WITHOUT_TAG";
pub const BASELINE_UNRELEASED: &str = "BASELINE_UNRELEASED";
pub const RESUME: &str = "RESUME";
pub const INVALID_TRANSITION: &str = "INVALID_TRANSITION";
pub const RELEASE_DUE: &str = "RELEASE_DUE";

pub const STATES: &[&str] = &[
    INVALID_SUBJECT,
    COLLISION_TAG_ELSEWHERE,
    ABANDONED_VERSION,
    ABANDONED_TAG_INCONSISTENT,
    ALREADY_RELEASED,
    RELEASE_MISMATCH,
    NO_CHANGE,
    COLLISION_RELEASE_WITHOUT_TAG,
    BASELINE_UNRELEASED,
    RESUME,
    INVALID_TRANSITION,
    RELEASE_DUE,
];
/// The states that a CI run succeeds on, sorted.
pub const SUCCESS_STATES: &[&str] = &[
    ABANDONED_VERSION,
    ALREADY_RELEASED,
    NO_CHANGE,
    RELEASE_DUE,
    RESUME,
];
/// The states that [`publish`] acts on, sorted.
pub const PUBLISHING_STATES: &[&str] = &[RELEASE_DUE, RESUME];

pub const TAGS_REFSPEC: &str = "refs/tags/*:refs/tags/*";

/// The built-in default of the `timeouts.release_command_seconds` setting.
pub const COMMAND_TIMEOUT_SECONDS: Timeout = Timeout::Int(1800);

static PROCESS_COMMAND_TIMEOUT_SECONDS: RwLock<Option<Timeout>> = RwLock::new(None);

/// Sets the process-wide `timeouts.release_command_seconds`; `None` is
/// [`COMMAND_TIMEOUT_SECONDS`].
pub fn set_process_command_timeout_seconds(value: Option<Timeout>) {
    *PROCESS_COMMAND_TIMEOUT_SECONDS
        .write()
        .unwrap_or_else(PoisonError::into_inner) = value;
}

/// The timeout of the build and verify commands in force, read at call time.
pub fn command_timeout_seconds() -> Timeout {
    PROCESS_COMMAND_TIMEOUT_SECONDS
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .unwrap_or(COMMAND_TIMEOUT_SECONDS)
}

/// Runs a `build` or `verify` command of the policy: argv, extra environment, working directory.
pub type CommandRunner<'a> = dyn Fn(&[String], &Table, &Path) -> Result<GitOutput, GitError> + 'a;

/// Runs a policy command without a shell, in `cwd`, with `env` over this process's environment,
/// whose `GIT_*` variables do not all reach it, and standard input closed.
pub fn run_command(argv: &[String], env: &Table, cwd: &Path) -> Result<GitOutput, GitError> {
    let argv: Vec<OsString> = argv.iter().map(OsString::from).collect();
    let mut environment = policy_environ();
    for (name, value) in env {
        environment.insert(name.into(), value.into());
    }
    let result = run(&Call {
        argv: &argv,
        env: &environment,
        cwd: Some(cwd),
        input: Input::Null,
        timeout: command_timeout_seconds(),
        is_the_users: true,
    });
    match result {
        // A directory that cannot be entered is the file that Python names.
        Err(GitError::Spawn(error)) => Err(GitError::Spawn(
            match std::fs::metadata(cwd.join(".")).err() {
                Some(refused) => SpawnError {
                    errno: refused.raw_os_error().unwrap_or(error.errno),
                    filename_repr: format!("PosixPath({})", py_repr_str(&path_text(cwd))),
                },
                None => error,
            },
        )),
        other => other,
    }
}

/// What the transaction acts on: the repository, the policy committed at the classified commit,
/// the git host, and the runners.
pub struct ReleaseContext<'a> {
    pub repo_root: PathBuf,
    pub policy: RepositoryPolicy,
    pub forge: Box<dyn Forge + 'a>,
    /// `None` runs the real `git`. The reads of the policy always do.
    pub git_runner: Option<Box<Runner<'a>>>,
    pub command_runner: Box<CommandRunner<'a>>,
    /// Sleeps for some seconds between the reads of [`ClassifyOptions::tag_retry`].
    pub sleep: Box<dyn Fn(f64) + 'a>,
}

impl<'a> ReleaseContext<'a> {
    /// A context with the real runners.
    pub fn new(
        repo_root: impl Into<PathBuf>,
        policy: RepositoryPolicy,
        forge: Box<dyn Forge + 'a>,
    ) -> Self {
        ReleaseContext {
            repo_root: repo_root.into(),
            policy,
            forge,
            git_runner: None,
            command_runner: Box::new(run_command),
            sleep: Box::new(|seconds| std::thread::sleep(Duration::from_secs_f64(seconds))),
        }
    }

    pub fn release(&self) -> &repo_policy::Release {
        &self.policy.release
    }

    pub fn remote(&self) -> &str {
        &self.policy.trunk_remote
    }

    fn git(&self) -> Option<&Runner<'a>> {
        self.git_runner.as_deref()
    }
}

/// `(base commit, commit)`: the first-parent range that a release covers. No base: all of the
/// history.
pub type ReleaseRange = (Option<String>, String);

/// The state of the trunk commit `commit` for `version`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Classification {
    /// One of [`STATES`].
    pub state: &'static str,
    pub version: String,
    pub tag: String,
    pub commit: String,
    /// The commit that a publishing state builds, verifies and publishes: the tag's own commit when
    /// the tag exists, else `commit`.
    pub target: String,
    pub tag_commit: Option<String>,
    pub release: Option<Release>,
    pub detail: String,
    /// The tags behind [`BASELINE_UNRELEASED`].
    pub unsettled: Vec<String>,
    /// What is wrong with the assets ([`RELEASE_MISMATCH`]), or the commits that cannot be
    /// classified ([`INVALID_SUBJECT`]).
    pub problems: Vec<String>,
    /// [`RELEASE_DUE`] only: the range that the release notes are read from.
    pub release_range: Option<ReleaseRange>,
}

impl Classification {
    pub fn succeeded(&self) -> bool {
        SUCCESS_STATES.contains(&self.state)
    }

    pub fn publishes(&self) -> bool {
        PUBLISHING_STATES.contains(&self.state)
    }

    /// The CI outputs; `commit` is the target.
    pub fn outputs(&self) -> [(&'static str, &str); 4] {
        [
            ("state", self.state),
            ("version", &self.version),
            ("tag", &self.tag),
            ("commit", &self.target),
        ]
    }
}

/// What [`publish`] did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishOutcome {
    pub state: &'static str,
    pub tag: String,
    pub target: String,
    /// `created`, `resumed_draft` or `already_published`.
    pub action: &'static str,
    /// Whether this run pushed the tag.
    pub tagged: bool,
    pub uploaded: Vec<String>,
    pub url: String,
    /// Where the release notes came from; empty when the policy does not use `{release_notes}`.
    pub notes: String,
}

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn optional(value: Option<&str>) -> Value {
    value.map_or(Value::None, string)
}

fn strings(values: &[String]) -> Value {
    Value::List(values.iter().map(string).collect())
}

fn refuse(message: impl Into<String>, evidence: Vec<(&str, Value)>) -> ReleaseError {
    ControllerError::new(ErrorKind::ReleaseTransactionError, message)
        .with_evidence(runtime::evidence(evidence))
        .into()
}

/// `str(value)` of a text that may be `None`.
fn or_none(value: Option<&str>) -> &str {
    value.unwrap_or("None")
}

fn raised(error: Raised) -> ReleaseError {
    match error {
        Raised::Refusal(error) => error.into(),
        Raised::Exception(error) => error.into(),
    }
}

/// `repr(sorted(names))`.
fn listed<'a>(names: impl IntoIterator<Item = &'a String>) -> String {
    py_repr_list(&sorted(names))
}

fn sorted<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut names: Vec<String> = names.into_iter().cloned().collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// Artifacts, checksums and the policy's commands.
// ---------------------------------------------------------------------------

/// The values of the policy's templates.
fn values<'a>(version: &'a str, tag: &'a str, commit: &'a str) -> Vec<(&'static str, &'a str)> {
    vec![("version", version), ("tag", tag), ("commit", commit)]
}

/// The policy's artifact paths for `version`, relative to the repository root. Their file names are
/// the names of the release's assets, so two paths with one file name refuse.
pub fn artifact_paths(ctx: &ReleaseContext, version: &str) -> Res<Vec<String>> {
    let release = ctx.release();
    let render = |path: &String| repo_policy::render(path, &[("version", version)]);
    let paths: Vec<String> = release
        .artifact_paths
        .iter()
        .map(render)
        .collect::<Result<_, _>>()?;
    let names: BTreeSet<&str> = paths.iter().map(|path| file_name(path)).collect();
    if names.len() != paths.len() || names.contains(release.checksums.as_str()) {
        let message = format!(
            "the artifact paths {} do not have distinct file names apart from {}",
            py_repr_list(&paths),
            release.checksums
        );
        return Err(refuse(message, vec![("paths", strings(&paths))]));
    }
    Ok(paths)
}

/// The file name of a path that the policy checked.
fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Every asset of a complete release: the artifacts' file names, then the checksums file.
pub fn asset_names(ctx: &ReleaseContext, version: &str) -> Res<Vec<String>> {
    let paths = artifact_paths(ctx, version)?;
    let mut names: Vec<String> = paths
        .iter()
        .map(|path| file_name(path).to_owned())
        .collect();
    names.push(ctx.release().checksums.clone());
    Ok(names)
}

fn read_file(path: &Path) -> Result<Vec<u8>, WorkflowError> {
    read_bytes(path).map_err(|error| error.exception(path))
}

pub fn sha256_file(path: &Path) -> Result<String, WorkflowError> {
    read_file(path).map(|data| sha256_hex(&data))
}

/// The `sha256sum` format, sorted by name.
pub fn render_checksums(digests: &[(String, String)]) -> Vec<u8> {
    let mut lines: Vec<&(String, String)> = digests.iter().collect();
    lines.sort();
    let lines = lines
        .iter()
        .map(|(name, digest)| format!("{digest}  {name}\n"));
    lines.collect::<String>().into_bytes()
}

/// `(name, SHA-256)` of each line of `sha256sum` output. A malformed line, or a name listed twice,
/// is a `ValueError`.
pub fn parse_checksums(data: &[u8]) -> Result<Table, WorkflowError> {
    let text =
        decode_utf8_strict(data).map_err(|error| value_error(format!("not UTF-8: {error}")))?;
    let mut listing = Table::new();
    for line in splitlines(&text, false) {
        let Some((digest, name)) = checksum_line(line) else {
            return Err(value_error(format!("malformed line {}", py_repr_str(line))));
        };
        if listing.iter().any(|(known, _)| known == name) {
            return Err(value_error(format!("{name} is listed twice")));
        }
        listing.push((name.to_owned(), digest.to_owned()));
    }
    Ok(listing)
}

/// `^([0-9a-f]{64}) [ *](.+)$` of a line without its end.
fn checksum_line(line: &str) -> Option<(&str, &str)> {
    let (digest, rest) = line.split_at_checked(64)?;
    let name = rest
        .strip_prefix("  ")
        .or_else(|| rest.strip_prefix(" *"))?;
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    (digest.bytes().all(hex) && !name.is_empty()).then_some((digest, name))
}

/// Writes the checksums file `name` into `directory`.
pub fn write_checksums(directory: &Path, digests: &[(String, String)], name: &str) -> Res<PathBuf> {
    let target = py_join(directory, Path::new(name));
    runtime::assert_contained(directory, &target).map_err(raised)?;
    write_bytes(&target, &render_checksums(digests))?;
    Ok(target)
}

/// The exit status and the last 2000 characters of the output.
fn command_failure(result: &GitOutput) -> String {
    let output = [&result.stdout, &result.stderr].map(|data| String::from_utf8_lossy(data));
    let output = output.concat();
    let output = py_strip(&output);
    let skipped = output.chars().count().saturating_sub(2000);
    let tail: String = output.chars().skip(skipped).collect();
    let colon = if tail.is_empty() { "" } else { ": " };
    format!("exit {}{colon}{tail}", result.status)
}

fn run_policy_command(
    ctx: &ReleaseContext,
    command: &Command,
    values: &[(&str, &str)],
) -> Res<GitOutput> {
    let (argv, env) = command.render(values)?;
    (ctx.command_runner)(&argv, &env, &ctx.repo_root).map_err(|error| match error {
        GitError::Spawn(_) | GitError::Timeout { .. } => refuse(
            format!("{} could not run: {error}", argv[0]),
            vec![("argv", strings(&argv))],
        ),
        other => GitRepoError::Raised(workflow_core::wferr::Error::Git(other)),
    })
}

/// Runs the policy's `verify` command on `artifact` for `commit`: `None` when it passes, else the
/// failure.
pub fn verify_artifact(
    ctx: &ReleaseContext,
    artifact: &Path,
    version: &str,
    commit: &str,
) -> Res<Option<String>> {
    let (tag, path) = (ctx.release().tag_for(version)?, path_text(artifact));
    let mut values = values(version, &tag, commit);
    values.push(("artifact", &path));
    let result = run_policy_command(ctx, &ctx.release().verify, &values)?;
    let failure = || {
        format!(
            "{} fails verify ({})",
            py_name(artifact),
            command_failure(&result)
        )
    };
    Ok((result.status != 0).then(failure))
}

/// Why the assets `names`, downloaded into `directory`, are not a consistent set for `commit`:
/// exactly the artifacts and the checksums file, a checksums file that lists exactly the other
/// assets with their digests, and artifacts that all pass `verify`. Empty when they are.
pub fn asset_set_problems(
    ctx: &ReleaseContext,
    directory: &Path,
    names: &[String],
    version: &str,
    commit: &str,
) -> Res<Vec<String>> {
    let expected = asset_names(ctx, version)?;
    let checksums = &ctx.release().checksums;
    let at = |name: &String| py_join(directory, Path::new(name));
    let mut problems = Vec::new();
    let without = |names: &[String], others: &[String]| {
        let left: BTreeSet<&String> = names.iter().filter(|name| !others.contains(name)).collect();
        (!left.is_empty()).then(|| listed(left))
    };
    if let Some(missing) = without(&expected, names) {
        problems.push(format!("missing asset(s) {missing}"));
    }
    if let Some(extra) = without(names, &expected) {
        problems.push(format!("unexpected asset(s) {extra}"));
    }
    if names.contains(checksums) {
        match parse_checksums(&read_file(&at(checksums))?) {
            Err(error) => problems.push(format!("{checksums} is unreadable: {}", error.message())),
            Ok(listing) => {
                let others = sorted(names.iter().filter(|name| *name != checksums));
                let recorded = sorted(listing.iter().map(|(name, _)| name));
                if recorded != others {
                    problems.push(format!(
                        "{checksums} lists {}, the other assets are {}",
                        py_repr_list(&recorded),
                        py_repr_list(&others)
                    ));
                }
                for name in &others {
                    let digest = listing.iter().find(|(listed, _)| listed == name);
                    if let Some((_, digest)) = digest {
                        if *digest != sha256_file(&at(name))? {
                            problems
                                .push(format!("{checksums} records the wrong SHA-256 for {name}"));
                        }
                    }
                }
            }
        }
    }
    let artifacts = &expected[..expected.len() - 1];
    for name in artifacts.iter().filter(|name| names.contains(name)) {
        problems.extend(verify_artifact(ctx, &at(name), version, commit)?);
    }
    Ok(problems)
}

/// Downloads the assets of `release` into the empty `directory` and returns their names. Refuses
/// when the files on disk are not exactly the assets that the release lists.
fn downloaded(
    ctx: &ReleaseContext,
    tag: &str,
    directory: &Path,
    release: &Release,
) -> Res<Vec<String>> {
    let names: Vec<String> = release.assets.iter().map(|a| a.name.clone()).collect();
    if names.iter().collect::<BTreeSet<_>>().len() != names.len() {
        let message = format!(
            "the release for {tag} lists an asset name twice: {}",
            py_repr_list(&names)
        );
        return Err(refuse(message, vec![("tag", string(tag))]));
    }
    if !names.is_empty() {
        ctx.forge.download_assets(tag, directory)?;
    }
    let mut on_disk = scandir_names(directory)?;
    on_disk.sort_by_cached_key(|name| str_units(name.as_bytes()));
    if !on_disk.iter().eq(sorted(&names).iter().map(OsStr::new)) {
        let shown = |name: &OsString| py_repr_code_points(&str_units(name.as_bytes()));
        let on_disk: Vec<String> = on_disk.iter().map(shown).collect();
        let message = format!(
            "downloading {tag}'s assets gave [{}], the release lists {}",
            on_disk.join(", "),
            listed(&names)
        );
        return Err(refuse(message, vec![("tag", string(tag))]));
    }
    Ok(names)
}

/// `tempfile.TemporaryDirectory(prefix=...)` around `body`. A failed removal is the error, as in
/// Python.
fn with_scratch<T>(prefix: &str, body: impl FnOnce(&Path) -> Res<T>) -> Res<T> {
    let directory = SystemTempRoot
        .make_dir(prefix)
        .map_err(|error| gitrepo::temp_error(&error))?;
    let result = body(&directory);
    remove_scratch(&directory)?;
    result
}

/// Removes the directory. One that a command made read-only is opened first.
fn remove_scratch(directory: &Path) -> Result<(), WorkflowError> {
    let gone = |error: io::Error| match error.kind() {
        io::ErrorKind::NotFound => Ok(()),
        _ => Err(error),
    };
    let remove = || std::fs::remove_dir_all(directory).or_else(gone);
    remove()
        .or_else(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => {
                open_tree(directory);
                remove()
            }
            _ => Err(error),
        })
        .map_err(|error| oserror(&error, Some(directory), None))
}

/// Gives the owner every right on the directories of a tree, links not followed.
fn open_tree(directory: &Path) {
    let _ = std::fs::set_permissions(directory, std::fs::Permissions::from_mode(0o700));
    for entry in std::fs::read_dir(directory).into_iter().flatten().flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            open_tree(&entry.path());
        }
    }
}

/// [`asset_set_problems`] of `release`, downloaded to a scratch directory.
pub fn release_problems(
    ctx: &ReleaseContext,
    tag: &str,
    release: &Release,
    version: &str,
    commit: &str,
) -> Res<Vec<String>> {
    with_scratch("release-assets-", |directory| {
        let names = downloaded(ctx, tag, directory, release)?;
        asset_set_problems(ctx, directory, &names, version, commit)
    })
}

// ---------------------------------------------------------------------------
// Classification.
// ---------------------------------------------------------------------------

fn resolve_commit(ctx: &ReleaseContext, commit: &str) -> Res<String> {
    gitrepo::ref_commit(&ctx.repo_root, commit, ctx.git(), false)?.ok_or_else(|| {
        let message = format!("{commit} does not name a commit");
        refuse(message, vec![("commit", string(commit))])
    })
}

fn require_on_trunk(ctx: &ReleaseContext, commit: &str) -> Res<()> {
    let (remote, trunk) = (ctx.remote(), &ctx.policy.trunk_branch);
    let tip = gitrepo::fetch_branch(&ctx.repo_root, remote, trunk, ctx.git())?;
    if gitrepo::is_ancestor(&ctx.repo_root, commit, &tip, ctx.git())? {
        return Ok(());
    }
    let message =
        format!("{commit} is not on {remote}/{trunk} ({tip}); only a trunk commit is classified");
    let evidence = vec![("commit", string(commit)), ("trunk_tip", string(&tip))];
    Err(refuse(message, evidence))
}

/// `str(int(digits) + 1)`.
fn next_number(digits: &str) -> String {
    let kept = digits.trim_end_matches('9');
    let zeros = "0".repeat(digits.len() - kept.len());
    let raised = match kept.bytes().last() {
        Some(last) => format!("{}{}", &kept[..kept.len() - 1], char::from(last + 1)),
        None => "1".to_owned(),
    };
    raised + &zeros
}

fn bumped(version: &VersionKey, bump: &str) -> String {
    let [major, minor, patch] = version.numbers();
    match bump {
        conventional_commit::MAJOR => format!("{}.0.0", next_number(major)),
        conventional_commit::MINOR => format!("{major}.{}.0", next_number(minor)),
        conventional_commit::PATCH => format!("{major}.{minor}.{}", next_number(patch)),
        _ => format!("{major}.{minor}.{patch}"),
    }
}

/// The highest bump that the first-parent commits since the base ask for, and the commits that no
/// subject or override classifies.
struct RangeBump {
    bump: &'static str,
    invalid: Vec<String>,
}

/// `BUMPS.index(bump)`.
fn rank(bump: &str) -> Result<usize, WorkflowError> {
    let found = conventional_commit::BUMPS.iter().position(|b| *b == bump);
    found.ok_or_else(|| value_error("tuple.index(x): x not in tuple"))
}

/// Whether `error` is a refusal of this kind; `None` hands it back to be let through.
fn refusal_of(error: ReleaseError, kind: ErrorKind) -> Result<ControllerError, ReleaseError> {
    match error {
        GitRepoError::Refused(refusal) if refusal.kind.is_a(kind) => Ok(refusal),
        other => Err(other),
    }
}

/// Classifies each first-parent commit of `base..commit`. A legacy commit (no policy committed at
/// it, or one with the other trigger) contributes nothing. Any other contributes the bump of its
/// subject under the change types committed at it, else the entry of `commit`'s `bump_overrides`.
///
/// An override never replaces a decision. A policy that cannot be parsed is never read as legacy:
/// it refuses, unless an override settles it. A failed Git read of a policy always refuses.
fn range_bump(ctx: &ReleaseContext, base: Option<&str>, commit: &str) -> Res<RangeBump> {
    let overrides = &ctx.release().bump_overrides;
    let mut highest = 0;
    let mut invalid = Vec::new();
    for (sha, subject) in gitrepo::first_parent_subjects(&ctx.repo_root, base, commit, ctx.git())? {
        let shown = py_repr_str(&subject);
        let settled = overrides.iter().find(|(name, _)| *name == sha);
        let policy_refusal = |message: String, error: ControllerError| {
            let evidence = vec![
                ("commit", string(&sha)),
                ("subject", string(&subject)),
                ("policy_error", string(error.message)),
            ];
            refuse(message, evidence)
        };
        let raw = match repo_policy::read_committed_policy_bytes(&ctx.repo_root, &sha) {
            Ok(raw) => raw,
            Err(error) => {
                let error = refusal_of(error, ErrorKind::InvalidRepositoryPolicyError)?;
                let message = format!(
                    "the policy committed at {sha} ({shown}) cannot be read from Git: {}",
                    error.message
                );
                return Err(policy_refusal(message, error));
            }
        };
        let (bump, decided) = match repo_policy::parse_committed_policy(raw.as_deref(), &sha) {
            Err(error) => {
                let error = refusal_of(error, ErrorKind::InvalidRepositoryPolicyError)?;
                let Some((_, bump)) = settled else {
                    let message = format!(
                        "the policy committed at {sha} ({shown}) cannot be read: {}; add the \
                         commit to release.bump_overrides in {POLICY_PATH} in a pull request",
                        error.message
                    );
                    return Err(policy_refusal(message, error));
                };
                (rank(bump)?, None)
            }
            Ok(Some(policy)) if policy.release.trigger == TRIGGER_CONVENTIONAL_COMMIT => {
                let change_types = policy.release.change_types.into_iter().collect();
                match conventional_commit::bump(&subject, &change_types) {
                    Ok(bump) => (rank(bump)?, Some(format!("{bump} by its subject"))),
                    Err(error) => {
                        let Some((_, bump)) = settled else {
                            invalid.push(format!("{sha} {shown}: {}", error.message));
                            continue;
                        };
                        (rank(bump)?, None)
                    }
                }
            }
            Ok(_) => {
                let decided = "a legacy commit (no conventional_commit policy at it), which \
                               releases nothing";
                (rank(conventional_commit::NONE)?, Some(decided.to_owned()))
            }
        };
        if let (Some(decided), Some(_)) = (decided, settled) {
            let message = format!(
                "release.bump_overrides names {sha} ({shown}), which is already classified: \
                 {decided}; remove the entry in a pull request"
            );
            let evidence = vec![
                ("commit", string(&sha)),
                ("subject", string(&subject)),
                ("classification", string(decided)),
            ];
            return Err(refuse(message, evidence));
        }
        highest = highest.max(bump);
    }
    Ok(RangeBump {
        bump: conventional_commit::BUMPS[highest],
        invalid,
    })
}

/// A release tag, with the version that it renders from.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseTag {
    pub name: String,
    pub version: String,
    pub commit: String,
}

/// The tags that the tag format renders from a version, in the remote's order.
fn matching_tags(
    ctx: &ReleaseContext,
    remote_tags: &[(String, String)],
) -> Result<Vec<ReleaseTag>, WorkflowError> {
    let mut matching = Vec::new();
    for (name, commit) in remote_tags {
        if let Some(version) = ctx.release().version_of_tag(name) {
            if ctx.release().tag_for(&version)? == *name {
                matching.push(ReleaseTag {
                    name: name.clone(),
                    version,
                    commit: commit.clone(),
                });
            }
        }
    }
    Ok(matching)
}

/// The rule for a base tag: the one of `tags` with the highest version, below `below` when given.
/// `tags` holds only ancestors.
fn highest_tag<'a>(
    release: &repo_policy::Release,
    tags: &'a [ReleaseTag],
    below: Option<&VersionKey>,
) -> Result<Option<&'a ReleaseTag>, WorkflowError> {
    let mut highest: Option<(VersionKey, &ReleaseTag)> = None;
    for tag in tags {
        let key = release.version_key(&tag.version)?;
        if below.is_none_or(|below| key < *below)
            && highest.as_ref().is_none_or(|(found, _)| key > *found)
        {
            highest = Some((key, tag));
        }
    }
    Ok(highest.map(|(_, tag)| tag))
}

/// Seconds before each new read of a release that was found without its tag. A release that the
/// Controller just saw can be newer than its read of the tags; a tag still missing after the last
/// one is a real collision.
pub const TAG_VISIBILITY_DELAYS: &[f64] = &[2.0, 4.0, 8.0, 16.0, 30.0];

/// The keyword arguments of [`classify`].
#[derive(Clone, Copy, Debug)]
pub struct ClassifyOptions {
    /// Fetch every tag first.
    pub fetch_tags: bool,
    /// Download and verify the assets of a release published at the commit itself. The
    /// Controller's release wait does not, and then the state is [`ALREADY_RELEASED`].
    pub verify_assets: bool,
    /// Classify a [`COLLISION_RELEASE_WITHOUT_TAG`] again after each of
    /// [`TAG_VISIBILITY_DELAYS`], until the state is another one. For the release wait only.
    pub tag_retry: bool,
}

impl Default for ClassifyOptions {
    fn default() -> Self {
        ClassifyOptions {
            fetch_tags: true,
            verify_assets: true,
            tag_retry: false,
        }
    }
}

/// Classifies the trunk commit `commit`: the first state of [`STATES`] that holds. Fetches the
/// trunk and the tags, reads the remote's tags and each release that matters. Refuses when the
/// policy does not enable releases or `commit` is not on the trunk.
pub fn classify(
    ctx: &ReleaseContext,
    commit: &str,
    options: ClassifyOptions,
) -> Res<Classification> {
    let mut found = classify_once(ctx, commit, options)?;
    if options.tag_retry {
        for delay in TAG_VISIBILITY_DELAYS {
            if found.state != COLLISION_RELEASE_WITHOUT_TAG {
                break;
            }
            (ctx.sleep)(*delay);
            found = classify_once(ctx, commit, options)?;
        }
    }
    Ok(found)
}

fn classify_once(
    ctx: &ReleaseContext,
    commit: &str,
    options: ClassifyOptions,
) -> Res<Classification> {
    let (root, release) = (&ctx.repo_root, ctx.release());
    if !release.enabled {
        let message = format!("{POLICY_PATH} does not enable release");
        return Err(refuse(message, vec![("commit", string(commit))]));
    }
    let commit = resolve_commit(ctx, commit)?;
    require_on_trunk(ctx, &commit)?;
    let conventional = release.trigger == TRIGGER_CONVENTIONAL_COMMIT;
    let mut version = match conventional {
        true => String::new(),
        false => repo_policy::read_committed_version(root, &ctx.policy, &commit)?,
    };
    let abandoned = |tag: &String| release.abandoned_tags.contains(tag);

    if options.fetch_tags {
        gitrepo::fetch(root, ctx.remote(), &[TAGS_REFSPEC.to_owned()], ctx.git())?;
    }
    let remote_tags = gitrepo::ls_remote_tags(root, ctx.remote(), ctx.git())?;
    let mut ancestors = Vec::new();
    for tag in matching_tags(ctx, &remote_tags)? {
        if gitrepo::is_ancestor(root, &tag.commit, &commit, ctx.git())? {
            ancestors.push(tag);
        }
    }

    // The base's release, once it has been read.
    let mut viewed: Option<(&str, Option<Release>)> = None;
    let highest = highest_tag(release, &ancestors, None)?;
    let base_commit = highest.map(|tag| tag.commit.clone());
    if conventional {
        version = highest.map_or("0.0.0", |tag| &tag.version).to_owned();
        let mut settled = true;
        if let Some(base) = highest.filter(|tag| !abandoned(&tag.name)) {
            let found = ctx.forge.view_release(&base.name)?;
            settled = found.as_ref().is_some_and(|found| !found.is_draft);
            viewed = Some((&base.name, found));
        }
        // A base without a published release is resumed before anything after it is released.
        if settled {
            let ranged = range_bump(ctx, base_commit.as_deref(), &commit)?;
            let unreleased = |state, detail, problems| -> Res<Classification> {
                Ok(Classification {
                    state,
                    tag: release.tag_for(&version)?,
                    version: version.clone(),
                    commit: commit.clone(),
                    target: base_commit.clone().unwrap_or_else(|| commit.clone()),
                    tag_commit: base_commit.clone(),
                    release: None,
                    detail,
                    unsettled: Vec::new(),
                    problems,
                    release_range: None,
                })
            };
            if !ranged.invalid.is_empty() {
                let since = highest.map_or("the start of history", |tag| &tag.name);
                let detail = format!(
                    "{} commit(s) since {since} have no Conventional Commit subject the policy \
                     classifies: {}; add each to release.bump_overrides in {POLICY_PATH} in a \
                     pull request",
                    ranged.invalid.len(),
                    ranged.invalid.join("; ")
                );
                return unreleased(INVALID_SUBJECT, detail, ranged.invalid);
            }
            if highest.is_none() && ranged.bump == conventional_commit::NONE {
                let detail = "no release tag is reachable and no commit since the start of \
                              history releases";
                return unreleased(NO_CHANGE, detail.to_owned(), Vec::new());
            }
            version = bumped(&release.version_key(&version)?, ranged.bump);
        }
    }

    let key = release.version_key(&version)?;
    let tag = release.tag_for(&version)?;
    let tag_commit = remote_tags.iter().find(|(name, _)| *name == tag);
    let tag_commit = tag_commit.map(|(_, commit)| commit.clone());
    let found = match viewed {
        Some((name, found)) if name == tag => found,
        _ => ctx.forge.view_release(&tag)?,
    };

    let result = |state: &'static str, detail: String| Classification {
        state,
        version: version.clone(),
        tag: tag.clone(),
        commit: commit.clone(),
        target: tag_commit.clone().unwrap_or_else(|| commit.clone()),
        tag_commit: tag_commit.clone(),
        release: found.clone(),
        detail,
        unsettled: Vec::new(),
        problems: Vec::new(),
        release_range: None,
    };

    let published = found.as_ref().filter(|found| !found.is_draft);
    if let Some(at) = &tag_commit {
        if !ancestors.iter().any(|ancestor| ancestor.name == tag) {
            let detail =
                format!("{tag} exists at {at}, which is not {commit} or an ancestor of it");
            return Ok(result(COLLISION_TAG_ELSEWHERE, detail));
        }
    }
    if abandoned(&tag) {
        if tag_commit.is_some() && found.is_none() {
            let detail = format!("{tag} is acknowledged in abandoned_tags; no release");
            return Ok(result(ABANDONED_VERSION, detail));
        }
        let why = match found {
            Some(_) => "a release exists for it",
            None => "the tag does not exist",
        };
        let detail = format!("{tag} is in abandoned_tags, but {why}");
        return Ok(result(ABANDONED_TAG_INCONSISTENT, detail));
    }
    if let (Some(at), Some(published)) = (&tag_commit, published) {
        if *at != commit {
            let detail = format!("{tag} is published at {at}, an ancestor");
            return Ok(result(NO_CHANGE, detail));
        }
        if !options.verify_assets {
            let detail =
                format!("{tag} is published at {commit} (assets not verified by the Controller)");
            return Ok(result(ALREADY_RELEASED, detail));
        }
        let problems = release_problems(ctx, &tag, published, &version, &commit)?;
        if !problems.is_empty() {
            let detail = format!(
                "the published release for {tag} is inconsistent: {}",
                problems.join("; ")
            );
            return Ok(Classification {
                problems,
                ..result(RELEASE_MISMATCH, detail)
            });
        }
        let detail = format!("{tag} is published at {commit}");
        return Ok(result(ALREADY_RELEASED, detail));
    }
    if tag_commit.is_none() && found.is_some() {
        let detail = format!("a release named {tag} exists without the tag");
        return Ok(result(COLLISION_RELEASE_WITHOUT_TAG, detail));
    }

    // Every lower release tag in the history must be published, or acknowledged in the policy's
    // abandoned_tags, which is never read.
    let mut baseline = Vec::new();
    for ancestor in &ancestors {
        let lower = release.version_key(&ancestor.version)?;
        if lower < key {
            baseline.push((lower, &ancestor.name));
        }
    }
    baseline.sort_by(|a, b| a.0.cmp(&b.0));
    let mut unsettled = Vec::new();
    for (_, name) in baseline {
        if abandoned(name) {
            continue;
        }
        let lower = ctx.forge.view_release(name)?;
        if lower.is_none_or(|lower| lower.is_draft) {
            unsettled.push(name.clone());
        }
    }
    if !unsettled.is_empty() {
        let detail = format!(
            "lower tag(s) {} have no published release and are not in abandoned_tags; resume or \
             acknowledge them first",
            py_repr_list(&unsettled)
        );
        return Ok(Classification {
            unsettled,
            ..result(BASELINE_UNRELEASED, detail)
        });
    }
    if let Some(at) = &tag_commit {
        let with = match found {
            Some(_) => "a draft release",
            None => "no release",
        };
        return Ok(result(RESUME, format!("{tag} exists at {at} with {with}")));
    }
    if let Some(highest) = highest {
        if key <= release.version_key(&highest.version)? {
            let detail = format!(
                "{version} is not above {}, already in {commit}'s history",
                highest.name
            );
            return Ok(result(INVALID_TRANSITION, detail));
        }
    }
    let detail = format!("{version} has no tag and no release");
    Ok(Classification {
        release_range: Some((base_commit, commit.clone())),
        ..result(RELEASE_DUE, detail)
    })
}

/// The release tag that covers the trunk commit `commit`: the one with the lowest version among
/// those whose commit is a strict descendant of `commit` on the trunk. A later run that published
/// it released `commit` with it. Fetches the trunk and the tags, and writes nothing else.
pub fn covering_tag(ctx: &ReleaseContext, commit: &str) -> Res<Option<ReleaseTag>> {
    let (root, git) = (&ctx.repo_root, ctx.git());
    let tip = gitrepo::fetch_branch(root, ctx.remote(), &ctx.policy.trunk_branch, git)?;
    gitrepo::fetch(root, ctx.remote(), &[TAGS_REFSPEC.to_owned()], git)?;
    let mut lowest: Option<(VersionKey, ReleaseTag)> = None;
    for tag in matching_tags(ctx, &gitrepo::ls_remote_tags(root, ctx.remote(), git)?)? {
        if tag.commit != commit
            && gitrepo::is_ancestor(root, commit, &tag.commit, git)?
            && gitrepo::is_ancestor(root, &tag.commit, &tip, git)?
        {
            let key = ctx.release().version_key(&tag.version)?;
            if lowest.as_ref().is_none_or(|(found, _)| key < *found) {
                lowest = Some((key, tag));
            }
        }
    }
    Ok(lowest.map(|(_, tag)| tag))
}

// ---------------------------------------------------------------------------
// Build and verify, at the checked-out target commit.
// ---------------------------------------------------------------------------

fn checked_out(ctx: &ReleaseContext, commit: &str) -> Res<String> {
    let commit = resolve_commit(ctx, commit)?;
    let head = gitrepo::head_state(&ctx.repo_root, ctx.git(), false)?.commit;
    if head.as_deref() != Some(commit.as_str()) {
        let head = head.as_deref();
        let message = format!("HEAD is {}, not the target commit {commit}", or_none(head));
        let evidence = vec![("head", optional(head)), ("commit", string(commit))];
        return Err(refuse(message, evidence));
    }
    Ok(commit)
}

/// The built artifacts at their policy paths under `root` (default: the repository root). A
/// missing one refuses.
pub fn local_artifacts(
    ctx: &ReleaseContext,
    version: &str,
    root: Option<&Path>,
) -> Res<Vec<PathBuf>> {
    let root = root.unwrap_or(&ctx.repo_root);
    let files: Vec<PathBuf> = artifact_paths(ctx, version)?
        .iter()
        .map(|path| py_join(root, Path::new(path)))
        .collect();
    let missing: Vec<String> = files
        .iter()
        .filter(|path| !py_is_file(path))
        .map(|path| path_text(path))
        .collect();
    if !missing.is_empty() {
        let message = format!("built artifact(s) missing: {}", py_repr_list(&missing));
        return Err(refuse(message, vec![("missing", strings(&missing))]));
    }
    Ok(files)
}

/// The version that the build of `commit` carries. Under `conventional_commit` it is `version`,
/// the classified one, which nothing committed names. Under `version_change` it is the committed
/// one, and another `version` refuses.
pub fn build_version(ctx: &ReleaseContext, commit: &str, version: Option<&str>) -> Res<String> {
    let at_commit = || ("commit", string(commit));
    let version = version.filter(|version| !version.is_empty());
    if ctx.release().trigger == TRIGGER_CONVENTIONAL_COMMIT {
        let Some(version) = version else {
            let message = format!(
                "the release trigger is {}: the build needs the classified version, and none was \
                 given",
                py_repr_str(&ctx.release().trigger)
            );
            return Err(refuse(message, vec![at_commit()]));
        };
        if let Err(error) = ctx.release().version_key(version) {
            let message = format!("the classified version is invalid: {}", error.message());
            return Err(refuse(message, vec![at_commit()]));
        }
        return Ok(version.to_owned());
    }
    let committed = repo_policy::read_committed_version(&ctx.repo_root, &ctx.policy, commit)?;
    if let Some(version) = version.filter(|version| *version != committed) {
        let message = format!(
            "the classified version {version} is not {commit}'s committed version {committed}"
        );
        let evidence = vec![
            at_commit(),
            ("version", string(version)),
            ("committed", string(committed)),
        ];
        return Err(refuse(message, evidence));
    }
    Ok(committed)
}

/// Runs the policy's `build` command at the checked-out `commit` for the version of
/// [`build_version`], and returns the artifacts.
pub fn build(ctx: &ReleaseContext, commit: &str, version: Option<&str>) -> Res<Vec<PathBuf>> {
    let commit = checked_out(ctx, commit)?;
    let version = build_version(ctx, &commit, version)?;
    let tag = ctx.release().tag_for(&version)?;
    let values = values(&version, &tag, &commit);
    let result = run_policy_command(ctx, &ctx.release().build, &values)?;
    if result.status != 0 {
        let message = format!("the build command failed ({})", command_failure(&result));
        return Err(refuse(message, vec![("commit", string(commit))]));
    }
    local_artifacts(ctx, &version, None)
}

/// Runs the policy's `verify` command on every artifact, for `commit` and the version of
/// [`build_version`]. The first failure refuses.
pub fn verify(
    ctx: &ReleaseContext,
    commit: &str,
    version: Option<&str>,
    root: Option<&Path>,
) -> Res<Vec<PathBuf>> {
    let commit = resolve_commit(ctx, commit)?;
    let version = build_version(ctx, &commit, version)?;
    verified_artifacts(ctx, &version, &commit, root)
}

fn verified_artifacts(
    ctx: &ReleaseContext,
    version: &str,
    commit: &str,
    root: Option<&Path>,
) -> Res<Vec<PathBuf>> {
    let files = local_artifacts(ctx, version, root)?;
    for path in &files {
        if let Some(failure) = verify_artifact(ctx, path, version, commit)? {
            let evidence = vec![
                ("artifact", string(path_text(path))),
                ("commit", string(commit)),
            ];
            return Err(refuse(failure, evidence));
        }
    }
    Ok(files)
}

// ---------------------------------------------------------------------------
// The transaction.
// ---------------------------------------------------------------------------

/// The check after the publication: the release is published, and its assets are consistent for
/// `commit`.
pub fn verify_published(
    ctx: &ReleaseContext,
    tag: &str,
    version: &str,
    commit: &str,
) -> Res<Release> {
    let at_tag = || ("tag", string(tag));
    let found = ctx.forge.view_release(tag)?;
    let why = if found.is_none() {
        "missing"
    } else {
        "still a draft"
    };
    let Some(found) = found.filter(|found| !found.is_draft) else {
        let message = format!("after publication, {tag} is {why}");
        return Err(refuse(message, vec![at_tag()]));
    };
    let problems = release_problems(ctx, tag, &found, version, commit)?;
    if !problems.is_empty() {
        let message = format!(
            "the published release for {tag} is inconsistent: {}",
            problems.join("; ")
        );
        let evidence = vec![at_tag(), ("problems", strings(&problems))];
        return Err(refuse(message, evidence));
    }
    Ok(found)
}

/// `(file name, path)` of each built artifact.
type Built = Vec<(String, PathBuf)>;

fn digests(files: &Built) -> Result<Table, WorkflowError> {
    let digest = |(name, path): &(String, PathBuf)| Ok((name.clone(), sha256_file(path)?));
    files.iter().map(digest).collect()
}

/// `repr()` of a dict of texts.
fn repr_table(table: &Table) -> Result<String, WorkflowError> {
    let items = table
        .iter()
        .map(|(name, value)| (name.clone(), string(value)));
    Value::Dict(items.collect()).py_repr()
}

fn as_paths(files: &[PathBuf]) -> Vec<&Path> {
    files.iter().map(PathBuf::as_path).collect()
}

fn file_names(files: &[PathBuf]) -> Vec<String> {
    files.iter().map(|path| py_name(path)).collect()
}

/// Uploads what `draft` lacks, publishes it, and returns the uploaded names. An artifact that the
/// draft already holds counts, not the new build of it. A foreign asset, or one that does not
/// verify or contradicts the others, refuses before anything is uploaded.
fn complete_draft(
    ctx: &ReleaseContext,
    draft: &Release,
    tag: &str,
    version: &str,
    commit: &str,
    built: &Built,
    scratch: &Path,
) -> Res<Vec<String>> {
    let at_tag = || ("tag", string(tag));
    let present_dir = py_join(scratch, Path::new("present"));
    let stage = py_join(scratch, Path::new("stage"));
    mkdir_plain(&present_dir)?;
    mkdir_plain(&stage)?;
    let names = downloaded(ctx, tag, &present_dir, draft)?;
    let checksums = &ctx.release().checksums;
    let is_foreign =
        |name: &&String| *name != checksums && !built.iter().any(|(known, _)| known == *name);
    let foreign = sorted(names.iter().filter(is_foreign));
    if !foreign.is_empty() {
        let message = format!(
            "the draft release for {tag} holds foreign asset(s) {}; inspect it",
            py_repr_list(&foreign)
        );
        let evidence = vec![at_tag(), ("foreign", strings(&foreign))];
        return Err(refuse(message, evidence));
    }
    let mut files = Built::new();
    let mut uploads = Vec::new();
    for (name, path) in built {
        if !names.contains(name) {
            uploads.push(path.clone());
            files.push((name.clone(), path.clone()));
            continue;
        }
        let present = py_join(&present_dir, Path::new(name));
        if let Some(failure) = verify_artifact(ctx, &present, version, commit)? {
            let message = format!("the draft release for {tag}: {failure}; inspect it");
            return Err(refuse(message, vec![at_tag()]));
        }
        files.push((name.clone(), present));
    }
    let digests = digests(&files)?;
    if names.contains(checksums) {
        let data = read_file(&py_join(&present_dir, Path::new(checksums)))?;
        let listed = parse_checksums(&data).map_err(|error| {
            let message = format!(
                "the draft release for {tag} has an unreadable {checksums}: {}",
                error.message()
            );
            refuse(message, vec![at_tag()])
        })?;
        // Neither names a file twice.
        if listed.len() != digests.len() || !listed.iter().all(|line| digests.contains(line)) {
            let message = format!(
                "the draft release for {tag} has a {checksums} that does not match the artifacts \
                 ({} vs {}); inspect it",
                repr_table(&listed)?,
                repr_table(&digests)?
            );
            return Err(refuse(message, vec![at_tag()]));
        }
    } else {
        uploads.push(write_checksums(&stage, &digests, checksums)?);
    }
    if !uploads.is_empty() {
        ctx.forge.upload_assets(tag, &as_paths(&uploads))?;
    }
    ctx.forge.publish_draft(tag)?;
    Ok(file_names(&uploads))
}

// ---------------------------------------------------------------------------
// Release notes from the milestones.
// ---------------------------------------------------------------------------

fn opt_out() -> String {
    format!(
        "opt out for this release: a trunk commit that removes {{release_notes}} from \
         release.publication.notes in {POLICY_PATH} makes the publish render the fixed text"
    )
}

fn supply_fix(work_items: &[String]) -> String {
    let named = match work_items {
        [] => "each milestone of the range".to_owned(),
        items => items.join(", "),
    };
    format!(
        "fix: supply the notes in a later trunk commit, which the publish then releases, whose \
         message carries a release-notes block for {named}: the merged pull request's block copied \
         verbatim, or one printed by `python3 tools/release.py notes-block --work-item <id> \
         <file>`; or {}",
        opt_out()
    )
}

fn notes_refusal(what: &str, refusal: &Refusal, range: &ReleaseRange) -> ReleaseError {
    let fix = if refusal.supersedable {
        supply_fix(&refusal.work_items)
    } else {
        format!("fix: no supplied block can clear this; {}", opt_out())
    };
    let message = format!(
        "the release notes of {what} are {}: {}; {fix}",
        refusal.outcome,
        refusal.problems.join("; ")
    );
    let range = vec![optional(range.0.as_deref()), string(&range.1)];
    let evidence = vec![
        ("notes_outcome", string(refusal.outcome)),
        ("notes_problems", strings(&refusal.problems)),
        ("release_range", Value::List(range)),
    ];
    refuse(message, evidence)
}

/// The notes of a release range: the blocks in the messages of its first-parent commits. Reads no
/// tree and asks the git host nothing. Every refusal names its fix.
pub fn range_notes(ctx: &ReleaseContext, range: &ReleaseRange, what: &str) -> Res<Resolution> {
    let messages = match range_messages(ctx, range) {
        Ok(messages) => messages,
        Err(error) => {
            let error = refusal_of(error, ErrorKind::GitOperationError)?;
            let evidence = Value::Dict(error.evidence);
            // A listing that Git gave and that is not one names no command.
            let argv = match evidence.get("argv") {
                Some(Value::List(words)) if !words.is_empty() => {
                    let words = words.iter().map(|word| match word {
                        Value::Str(text) => Ok(text.clone()),
                        other => other.py_repr(),
                    });
                    words.collect::<Result<Vec<_>, _>>()?.join(" ")
                }
                _ => "git".to_owned(),
            };
            let failed = match evidence.get("exit_code") {
                None | Some(Value::None) => "failed".to_owned(),
                Some(status) => format!("failed (exit {})", status.py_repr()?),
            };
            let message = format!(
                "the release notes of {what} are unreadable: {argv} {failed}: {}; fix: rerun the \
                 publish",
                error.message
            );
            let evidence = vec![
                ("notes_outcome", string(release_notes::UNREADABLE)),
                ("git", evidence),
            ];
            return Err(refuse(message, evidence));
        }
    };
    let messages: Vec<(&str, &[u8])> = messages
        .iter()
        .map(|(sha, message)| (sha.as_str(), message.as_slice()))
        .collect();
    release_notes::resolve(&messages).map_err(|refusal| notes_refusal(what, &refusal, range))
}

fn range_messages(ctx: &ReleaseContext, range: &ReleaseRange) -> Res<Vec<(String, Vec<u8>)>> {
    let (root, (base, commit)) = (&ctx.repo_root, range);
    let commits = gitrepo::first_parent_subjects(root, base.as_deref(), commit, ctx.git())?;
    commits
        .into_iter()
        .map(|(sha, _)| {
            let message = gitrepo::commit_message(root, &sha, ctx.git())?;
            Ok((sha, message))
        })
        .collect()
}

/// The notes template rendered with `notes`, without whitespace at its end: the message of the tag
/// and the notes of the release.
pub fn render_notes(ctx: &ReleaseContext, version: &str, commit: &str, notes: &str) -> Res<String> {
    let tag = ctx.release().tag_for(version)?;
    let mut values = values(version, &tag, commit);
    values.push(("release_notes", notes));
    let text = repo_policy::render(&ctx.release().publication_notes, &values)?;
    Ok(text.trim_end_matches(is_space).to_owned())
}

fn first_difference(a: &str, b: &str) -> String {
    let (left, right): (Vec<&str>, Vec<&str>) = (a.split('\n').collect(), b.split('\n').collect());
    let mut pairs = left.iter().zip(&right).enumerate();
    match pairs.find(|(_, (x, y))| x != y) {
        Some((index, (x, y))) => {
            format!(
                "line {}: {} vs {}",
                index + 1,
                py_repr_str(x),
                py_repr_str(y)
            )
        }
        None => format!(
            "line {}: the texts hold {} and {} lines",
            left.len().min(right.len()) + 1,
            left.len(),
            right.len()
        ),
    }
}

/// The notes of a tag that has no release yet: its own message, but only when the notes read again
/// from the tag's range and rendered by the current template are the same bytes. Anything else
/// refuses before the release is created. `remote` reads the remote's tag, because after a lost
/// race the local one is this run's own.
pub fn resumed_tag_notes(
    ctx: &ReleaseContext,
    tag: &str,
    version: &str,
    tag_commit: &str,
    remote: bool,
) -> Res<(String, Resolution)> {
    let root = &ctx.repo_root;
    let by_hand = format!("create the release for {tag} by hand, with the right notes");
    let refusal = |message: String, outcome: &str, git: Option<Value>| {
        let mut evidence = vec![("tag", string(tag)), ("notes_outcome", string(outcome))];
        evidence.extend(git.map(|git| ("git", git)));
        refuse(message, evidence)
    };
    let raw = match remote {
        true => gitrepo::remote_tag_message(root, ctx.remote(), tag, ctx.git()),
        false => gitrepo::tag_message(root, tag, ctx.git()),
    };
    let raw = match raw {
        Ok(raw) => raw,
        Err(error) => {
            let error = refusal_of(error, ErrorKind::GitOperationError)?;
            let message = format!(
                "the release notes of {tag} are unreadable: reading the tag failed ({}); fix: \
                 rerun the publish, or {by_hand}",
                error.message
            );
            let git = Value::Dict(error.evidence);
            return Err(refusal(message, release_notes::UNREADABLE, Some(git)));
        }
    };
    let Some(raw) = raw else {
        let message = format!(
            "the release notes of {tag} are unverified: {tag} is not an annotated tag, so it was \
             not created by the publish; fix: {by_hand}"
        );
        return Err(refusal(message, release_notes::UNVERIFIED, None));
    };
    let message = decode_utf8_strict(&raw).map_err(|error| {
        let message = format!(
            "the release notes of {tag} are unreadable: the tag message is not valid UTF-8 \
             ({error}); fix: {by_hand}"
        );
        refusal(message, release_notes::UNREADABLE, None)
    })?;
    let remote_tags = gitrepo::ls_remote_tags(root, ctx.remote(), ctx.git())?;
    let mut ancestors = Vec::new();
    for found in matching_tags(ctx, &remote_tags)? {
        if found.name != tag && gitrepo::is_ancestor(root, &found.commit, tag_commit, ctx.git())? {
            ancestors.push(found);
        }
    }
    let below = ctx.release().version_key(version)?;
    let base = highest_tag(ctx.release(), &ancestors, Some(&below))?;
    let range = (base.map(|base| base.commit.clone()), tag_commit.to_owned());
    let resolution = range_notes(ctx, &range, tag)?;
    let expected = render_notes(ctx, version, tag_commit, &resolution.text)?;
    if message.strip_suffix('\n') != Some(expected.as_str()) {
        let found = message.strip_suffix('\n').unwrap_or(&message);
        let message = format!(
            "{tag} is an unverified tag: its message is not the release notes recomputed for it \
             under the current template (a tag created before the opt-in, under another template, \
             or from a range whose blocks changed); first difference at {}; fix: {by_hand}",
            first_difference(found, &expected)
        );
        return Err(refusal(message, release_notes::UNVERIFIED, None));
    }
    Ok((expected, resolution))
}

/// Carries out the publishing classification of the trunk commit `commit`, which is decided here
/// again with fresh reads. `built_commit` is the commit that was built; the artifacts lie at their
/// policy paths under `artifacts_root`. `tagger` is the name and email of a new tag.
pub fn publish(
    ctx: &ReleaseContext,
    commit: &str,
    built_commit: &str,
    artifacts_root: Option<&Path>,
    tagger: Option<(&str, &str)>,
) -> Res<PublishOutcome> {
    let (root, release, remote) = (&ctx.repo_root, ctx.release(), ctx.remote());
    let commit = resolve_commit(ctx, commit)?;
    let built_commit = resolve_commit(ctx, built_commit)?;
    let state = classify(ctx, &commit, ClassifyOptions::default())?;
    let (tag, version) = (&state.tag, &state.version);
    let settled = matches!(state.state, ALREADY_RELEASED | NO_CHANGE);
    if settled && state.target == built_commit {
        let found = verify_published(ctx, tag, version, &built_commit)?;
        return Ok(PublishOutcome {
            state: state.state,
            tag: tag.clone(),
            target: built_commit,
            action: "already_published",
            tagged: false,
            uploaded: Vec::new(),
            url: found.url,
            notes: String::new(),
        });
    }
    if !state.publishes() {
        let message = format!("{}: {}; nothing to publish", state.state, state.detail);
        let evidence = vec![("state", string(state.state)), ("tag", string(tag))];
        return Err(refuse(message, evidence));
    }
    let target = &state.target;
    if *target != built_commit {
        let message = format!(
            "{} targets {target}, but the build is of {built_commit}",
            state.state
        );
        let evidence = vec![
            ("state", string(state.state)),
            ("target", string(target)),
            ("built_commit", string(built_commit)),
        ];
        return Err(refuse(message, evidence));
    }

    // 1. The built artifacts, verified again for the target.
    let files = verified_artifacts(ctx, version, target, artifacts_root)?;
    let built: Built = files
        .iter()
        .map(|path| (py_name(path), path.clone()))
        .collect();

    // 2. The tag, after the validation. When the policy asks for them, the notes come first.
    let values = values(version, tag, target);
    let fixed_notes = || repo_policy::render(&release.publication_notes, &values);
    let (mut tagged, mut raced) = (false, false);
    let mut notes_message = None;
    let mut notes_summary = String::new();
    if let Some(range) = &state.release_range {
        let message = if release.uses_release_notes() {
            let resolution = range_notes(ctx, range, tag)?;
            let message = render_notes(ctx, version, target, &resolution.text)?;
            notes_message = Some(message.clone());
            notes_summary = resolution.summary();
            message
        } else {
            fixed_notes()?
        };
        gitrepo::create_annotated_tag(root, tag, target, &message, tagger, ctx.git())?;
        match gitrepo::push_tag(root, remote, tag, ctx.git()) {
            Ok(_) => tagged = true,
            Err(error) => {
                let push = refusal_of(error, ErrorKind::GitOperationError)?;
                lost_push(ctx, &commit, &state, push)?;
                // The notes are the message of the tag that won, not this run's text.
                raced = true;
                notes_message = None;
                notes_summary = String::new();
            }
        }
    }

    // 3. The remote's tag names the target.
    let remote_commit = gitrepo::remote_tag_commit(root, remote, tag, ctx.git())?;
    let remote_commit = remote_commit.as_deref();
    if remote_commit != Some(target.as_str()) {
        let message = format!(
            "{remote}'s {tag} names {}, not {target}",
            or_none(remote_commit)
        );
        let evidence = vec![
            ("tag", string(tag)),
            ("remote_commit", optional(remote_commit)),
            ("target", string(target)),
        ];
        return Err(refuse(message, evidence));
    }

    // 4. The release, or what its draft lacks.
    let (action, uploaded) = match ctx.forge.view_release(tag)? {
        None => with_scratch("release-publish-", |scratch| {
            if release.uses_release_notes() && notes_message.is_none() {
                let (message, resolution) = resumed_tag_notes(ctx, tag, version, target, raced)?;
                notes_message = Some(message);
                notes_summary = format!("reused from tag {tag} ({})", resolution.summary());
            }
            let digests = digests(&built)?;
            let stage = py_join(scratch, Path::new("stage"));
            mkdir_plain(&stage)?;
            let mut uploads = files.clone();
            uploads.push(write_checksums(&stage, &digests, &release.checksums)?);
            let title = repo_policy::render(&release.publication_title, &values)?;
            let notes = match notes_message.take() {
                Some(message) => message,
                None => fixed_notes()?,
            };
            ctx.forge
                .create_release(tag, &as_paths(&uploads), &title, &notes)?;
            Ok(("created", file_names(&uploads)))
        })?,
        Some(found) if found.is_draft => with_scratch("release-publish-", |scratch| {
            let uploaded = complete_draft(ctx, &found, tag, version, target, &built, scratch)?;
            Ok(("resumed_draft", uploaded))
        })?,
        Some(_) => with_scratch("release-publish-", |_| {
            Ok(("already_published", Vec::new()))
        })?,
    };

    // 5. The published release, read again.
    let published = verify_published(ctx, tag, version, target)?;
    Ok(PublishOutcome {
        state: state.state,
        tag: tag.clone(),
        target: target.clone(),
        action,
        tagged,
        uploaded,
        url: published.url,
        notes: notes_summary,
    })
}

/// After a rejected push of the tag: goes on only when another run pushed the same tag at the same
/// target. The tags are not fetched, because the local one now differs from the remote's.
fn lost_push(
    ctx: &ReleaseContext,
    commit: &str,
    state: &Classification,
    push: ControllerError,
) -> Res<()> {
    let tag = &state.tag;
    let push = Value::Dict(push.evidence);
    let options = ClassifyOptions {
        fetch_tags: false,
        ..ClassifyOptions::default()
    };
    let again = match classify(ctx, commit, options) {
        Ok(again) => again,
        // The tag can be at a commit that this clone lacks.
        Err(error) => {
            let error = refusal_of(error, ErrorKind::GitOperationError)?;
            let message = format!(
                "pushing {tag} was rejected and {}'s tags could not be reclassified ({error})",
                ctx.remote()
            );
            return Err(refuse(message, vec![("tag", string(tag)), ("push", push)]));
        }
    };
    if again.state == RESUME && again.target == state.target {
        return Ok(());
    }
    let message = format!(
        "pushing {tag} was rejected and {tag} is now {} ({})",
        again.state, again.detail
    );
    let evidence = vec![
        ("tag", string(tag)),
        ("state", string(again.state)),
        ("push", push),
    ];
    Err(refuse(message, evidence))
}
