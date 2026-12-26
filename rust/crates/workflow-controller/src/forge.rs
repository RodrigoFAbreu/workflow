//! Port of `controller/forge.py`: the GitHub boundary, over the `gh` program.
//!
//! [`Forge`] is what the milestone-branch and release code talks to, [`GhForge`] its one
//! implementation. Every call names the policy's repository (`--repo OWNER/NAME`; `gh repo view`
//! takes it as an argument), so a checkout with several remotes never resolves to another one.
//!
//! What it never does: close, delete or comment, call `gh api`, or ask GitHub to merge later. The
//! one merge, [`Forge::merge_squash`], is bound to a head commit and is sent at once or refused.
//!
//! An answer that cannot be classified is a `ForgeUndecidableError`, never "absent". So is a
//! failed write, which may have happened: the caller reads again before it decides anything.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use workflow_core::errors::WorkflowError;
use workflow_core::forge::{temp_roots, under, world_writable, SystemEnviron};
use workflow_core::git::{
    subprocess_run, Captured, CwdRepr, GitEnv, GitError, GitOutput, SubprocessCall, Timeout,
};
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::pyfmt::os::{path_text, py_normalize, py_parent, py_realpath};
use workflow_core::pyfmt::{
    int_of_digits, is_space, py_lower, py_repr_list, py_repr_str, py_strip, splitlines,
};
use workflow_core::temp::SystemTempRoot;
use workflow_core::wferr;

use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::HostGit;
use crate::gitrepo::target;
use crate::gitrepo::{subprocess_runner, Runner};
use crate::value::{loads, Value};

/// What a function of this module raises: a `ForgeError` or one of its kinds, or another Python
/// exception that the module lets through. The Git boundary's type fits both.
pub use crate::gitrepo::GitRepoError as ForgeFailure;

type Res<T> = Result<T, ForgeFailure>;

pub const PR_FIELDS: &str = "number,state,isDraft,headRefName,headRefOid,baseRefName,\
    isCrossRepository,url,mergedAt,mergeCommit,title,body,mergeStateStatus";
pub const RELEASE_FIELDS: &str = "tagName,isDraft,assets,url";
pub const CHECK_FIELDS: &str = "name,state,bucket";
pub const RUN_FIELDS: &str = "databaseId,workflowName,status,conclusion,attempt,url";
/// The Workflow's own pull request query, whose output is reported verbatim: these fields and this
/// limit are the Workflow's, not the `forge.*` settings.
pub const REPORT_QUERY_FIELDS: &str =
    "number,url,state,headRefOid,reviewDecision,reviews,statusCheckRollup";
pub const REPORT_QUERY_LIMIT: usize = 200;

/// The built-in default of the `forge.pr_list_limit` setting. `gh` cuts a list at its limit, so a
/// full page is undecidable.
pub const PR_LIST_LIMIT: usize = 200;

static PROCESS_PR_LIST_LIMIT: RwLock<Option<usize>> = RwLock::new(None);

/// Sets the process-wide `forge.pr_list_limit`; `None` is [`PR_LIST_LIMIT`].
pub fn set_process_pr_list_limit(value: Option<usize>) {
    *PROCESS_PR_LIST_LIMIT
        .write()
        .unwrap_or_else(PoisonError::into_inner) = value;
}

/// The list limit in force, read at call time.
pub fn pr_list_limit() -> usize {
    PROCESS_PR_LIST_LIMIT
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .unwrap_or(PR_LIST_LIMIT)
}

/// Every `bucket` that `gh pr checks --json` documents, sorted. Another one is undecidable.
pub const CHECK_BUCKETS: &[&str] = &["cancel", "fail", "pass", "pending", "skipping"];
pub const PR_STATES: &[&str] = &["CLOSED", "MERGED", "OPEN"];

/// `gh pr checks`'s exit status for "some checks are still pending".
pub const GH_EXIT_CHECKS_PENDING: i32 = 8;
const NO_CHECKS_MESSAGE: &str = "no checks reported";
const RELEASE_NOT_FOUND_MESSAGE: &str = "release not found";

/// `re.match(r"^[0-9a-f]{40}([0-9a-f]{24})?$", text)`: `$` also matches before a final newline.
fn is_oid(text: &str) -> bool {
    let id = text.strip_suffix('\n').unwrap_or(text);
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RepositoryIdentity {
    pub name_with_owner: String,
    pub url: String,
}

/// A number is a [`PyInt`], because Python takes one of any size from `gh`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PullRequest {
    pub number: PyInt,
    /// One of [`PR_STATES`].
    pub state: String,
    pub is_draft: bool,
    pub head_ref: String,
    pub head_oid: String,
    pub base_ref: String,
    pub is_cross_repository: bool,
    pub url: String,
    pub merged_at: Option<String>,
    pub merge_commit: Option<String>,
    pub title: String,
    pub body: String,
    /// `mergeStateStatus` as GitHub reports it, not checked: one that the caller does not know
    /// means "not mergeable yet".
    pub merge_state: String,
}

/// Whether two pull request texts are the same but for what GitHub itself changes: CRLF line ends
/// and final newlines.
pub fn same_text(a: &str, b: &str) -> bool {
    let plain = |text: &str| text.replace("\r\n", "\n").trim_end_matches('\n').to_owned();
    plain(a) == plain(b)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Check {
    pub name: String,
    pub state: String,
    /// One of [`CHECK_BUCKETS`].
    pub bucket: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Checks {
    /// `gh` listed these.
    Checks(Vec<Check>),
    /// `gh` said that there are none.
    NoChecks,
}

impl Checks {
    /// The `outcome` of the Python class.
    pub fn outcome(&self) -> &'static str {
        match self {
            Checks::Checks(_) => "checks",
            Checks::NoChecks => "no_checks",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseAsset {
    pub name: String,
    pub size: PyInt,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Release {
    pub tag: String,
    pub is_draft: bool,
    pub url: String,
    pub assets: Vec<ReleaseAsset>,
}

/// One GitHub Actions run. `conclusion` is `None` until it has completed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Run {
    pub id: PyInt,
    pub workflow: String,
    pub status: String,
    pub conclusion: Option<String>,
    pub attempt: PyInt,
    pub url: String,
}

/// A git host, for one repository.
pub trait Forge {
    /// `OWNER/NAME`.
    fn repository(&self) -> &str;

    fn repository_identity(&self) -> Res<RepositoryIdentity>;

    /// Every pull request, in any state, whose head branch is named `head`. The base and the
    /// repository are the caller's to check: a pull request with the wrong base must be seen.
    fn list_prs(&self, head: &str) -> Res<Vec<PullRequest>>;

    fn view_pr(&self, number: &PyInt) -> Res<PullRequest>;

    /// Creates a draft and returns it as read again.
    fn create_draft_pr(&self, head: &str, base: &str, title: &str, body: &str) -> Res<PullRequest>;

    fn mark_ready(&self, number: &PyInt) -> Res<()>;

    /// Sets the title, the body or both, reads the pull request again, and refuses unless it shows
    /// the new values.
    fn edit_pr(&self, number: &PyInt, title: Option<&str>, body: Option<&str>) -> Res<PullRequest>;

    /// Squash-merges exactly the commit `head` now, or refuses. It does not read again: after a
    /// failure the merge may have happened, and the caller must look.
    fn merge_squash(&self, number: &PyInt, head: &str, subject: &str, body: &str) -> Res<()>;

    fn pr_checks(&self, number: &PyInt) -> Res<Checks>;

    /// The verbatim output of the Workflow's fixed query for `commit`, never parsed here.
    fn query_pull_requests(&self, commit: &str) -> Res<String>;

    /// Every run of `workflow` (a file name) for a push of `commit` to `branch`, newest first.
    fn commit_runs(&self, commit: &str, branch: &str, workflow: &str) -> Res<Vec<Run>>;

    /// The release of `tag`, or `None` when `gh` says that there is none.
    fn view_release(&self, tag: &str) -> Res<Option<Release>>;

    /// Publishes a release of the existing remote tag `tag`, never a draft.
    fn create_release(&self, tag: &str, files: &[&Path], title: &str, notes: &str) -> Res<()>;

    /// Attaches `files` to a draft release. Never replaces an asset.
    fn upload_assets(&self, tag: &str, files: &[&Path]) -> Res<()>;

    fn publish_draft(&self, tag: &str) -> Res<()>;

    /// Downloads every asset into `directory`; `gh` refuses to overwrite a file.
    fn download_assets(&self, tag: &str, directory: &Path) -> Res<()>;
}

// ---------------------------------------------------------------------------
// Refusals and fields.
// ---------------------------------------------------------------------------

type Evidence<'a> = Vec<(&'a str, Value)>;

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

fn argv_value(argv: &[OsString]) -> Value {
    Value::List(
        argv.iter()
            .map(|arg| string(arg.to_string_lossy()))
            .collect(),
    )
}

fn refused(kind: ErrorKind, message: String, evidence: Evidence) -> ForgeFailure {
    let evidence = evidence
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value));
    ControllerError::new(kind, message)
        .with_evidence(evidence.collect())
        .into()
}

/// `ForgeUndecidableError` with the call, what it answered, and `extra`.
fn undecidable(
    message: impl Into<String>,
    argv: &[OsString],
    result: Option<&GitOutput>,
    extra: Evidence,
) -> ForgeFailure {
    let mut details = vec![("argv", argv_value(argv))];
    if let Some(result) = result {
        details.push(("exit_code", Value::int(result.status.into())));
        details.push(("stderr", string(py_strip(&text(&result.stderr)))));
        details.push(("stdout", string(shortened(&text(&result.stdout)))));
    }
    details.extend(extra);
    refused(ErrorKind::ForgeUndecidableError, message.into(), details)
}

/// `bytes.decode("utf-8", "replace")`.
fn text(data: &[u8]) -> String {
    String::from_utf8_lossy(data).into_owned()
}

/// `text[:2000]`.
fn shortened(text: &str) -> String {
    text.chars().take(2000).collect()
}

/// `str(n)`.
fn digits(n: &PyInt) -> String {
    format!("{}{}", if n.neg { "-" } else { "" }, n.digits)
}

/// The Python type that a field must have.
#[derive(Clone, Copy)]
enum Kind {
    Str,
    Int,
    Bool,
    Dict,
    List,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Str => "str",
            Kind::Int => "int",
            Kind::Bool => "bool",
            Kind::Dict => "dict",
            Kind::List => "list",
        }
    }

    /// A bool is no int here.
    fn holds(self, value: &Value) -> bool {
        value.type_name() == self.name()
    }
}

/// `obj[key]` of a record that `gh` printed, refused when it is absent or of another type.
fn field<'a>(obj: &'a Value, key: &str, kind: Kind, argv: &[OsString]) -> Res<&'a Value> {
    let record = || vec![("record", obj.clone())];
    let Some(value) = obj.get(key) else {
        let message = format!("gh output lacks {}", py_repr_str(key));
        return Err(undecidable(message, argv, None, record()));
    };
    if !kind.holds(value) {
        let message = format!(
            "gh output has {} = {}, not <class '{}'>",
            py_repr_str(key),
            value.py_repr()?,
            kind.name()
        );
        return Err(undecidable(message, argv, None, record()));
    }
    Ok(value)
}

/// [`field`] with `nullable=True`: `None` for a null.
fn nullable<'a>(
    obj: &'a Value,
    key: &str,
    kind: Kind,
    argv: &[OsString],
) -> Res<Option<&'a Value>> {
    match obj.get(key) {
        Some(Value::None) => Ok(None),
        _ => field(obj, key, kind, argv).map(Some),
    }
}

fn str_field(obj: &Value, key: &str, argv: &[OsString]) -> Res<String> {
    match field(obj, key, Kind::Str, argv)? {
        Value::Str(value) => Ok(value.clone()),
        other => unreachable!("a checked str, not {other:?}"),
    }
}

/// A nullable text, where the empty one is `None` too.
fn optional_str_field(obj: &Value, key: &str, argv: &[OsString]) -> Res<Option<String>> {
    match nullable(obj, key, Kind::Str, argv)? {
        Some(Value::Str(value)) if !value.is_empty() => Ok(Some(value.clone())),
        _ => Ok(None),
    }
}

fn int_field(obj: &Value, key: &str, argv: &[OsString]) -> Res<PyInt> {
    match field(obj, key, Kind::Int, argv)? {
        Value::Int(value) => Ok(PyInt {
            neg: value.starts_with('-'),
            digits: value.trim_start_matches('-').to_owned(),
        }),
        other => unreachable!("a checked int, not {other:?}"),
    }
}

fn bool_field(obj: &Value, key: &str, argv: &[OsString]) -> Res<bool> {
    Ok(matches!(
        field(obj, key, Kind::Bool, argv)?,
        Value::Bool(true)
    ))
}

/// The JSON document that `gh` printed. One that this port does not read (a lone surrogate, very
/// deep nesting) is refused like one that is no JSON.
fn json(argv: &[OsString], out: &str, kind: Kind) -> Res<Value> {
    let stdout = || vec![("stdout", string(shortened(out)))];
    let Ok(value) = loads(out) else {
        return Err(undecidable("gh output is not JSON", argv, None, stdout()));
    };
    if !kind.holds(&value) {
        let message = format!("gh output is not a JSON {}", kind.name());
        return Err(undecidable(message, argv, None, stdout()));
    }
    Ok(value)
}

fn json_list(argv: &[OsString], out: &str) -> Res<Vec<Value>> {
    match json(argv, out, Kind::List)? {
        Value::List(items) => Ok(items),
        other => unreachable!("a checked list, not {other:?}"),
    }
}

fn pull_request(argv: &[OsString], obj: &Value) -> Res<PullRequest> {
    let record = || vec![("record", obj.clone())];
    let state = str_field(obj, "state", argv)?;
    let head_oid = str_field(obj, "headRefOid", argv)?;
    if !PR_STATES.contains(&state.as_str()) || !is_oid(&head_oid) {
        let message = "gh returned an unexpected pull request record";
        return Err(undecidable(message, argv, None, record()));
    }
    let merge_commit = match nullable(obj, "mergeCommit", Kind::Dict, argv)? {
        None => None,
        Some(merge) => Some(str_field(merge, "oid", argv)?),
    };
    if merge_commit.as_deref().is_some_and(|oid| !is_oid(oid)) {
        let message = "gh returned an unexpected merge commit";
        return Err(undecidable(message, argv, None, record()));
    }
    // The order decides which of several wrong fields is named.
    Ok(PullRequest {
        number: int_field(obj, "number", argv)?,
        state,
        is_draft: bool_field(obj, "isDraft", argv)?,
        head_ref: str_field(obj, "headRefName", argv)?,
        head_oid,
        base_ref: str_field(obj, "baseRefName", argv)?,
        is_cross_repository: bool_field(obj, "isCrossRepository", argv)?,
        url: str_field(obj, "url", argv)?,
        merged_at: optional_str_field(obj, "mergedAt", argv)?,
        merge_commit,
        title: str_field(obj, "title", argv)?,
        body: str_field(obj, "body", argv)?,
        merge_state: str_field(obj, "mergeStateStatus", argv)?,
    })
}

/// `(OWNER/NAME, number)` of `https://HOST/OWNER/NAME/pull/N`, and of nothing else.
fn pull_request_url(url: &str) -> Option<(String, &str)> {
    let parts: Vec<&str> = url.strip_prefix("https://")?.split('/').collect();
    let [host, owner, name, "pull", number] = parts[..] else {
        return None;
    };
    let word = |part: &str| !part.is_empty() && !part.contains(is_space);
    let digits = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    ([host, owner, name].into_iter().all(word) && digits)
        .then(|| (format!("{owner}/{name}"), number))
}

// ---------------------------------------------------------------------------
// Which `gh` may answer for the Workflow.
// ---------------------------------------------------------------------------

/// `shutil.which(gh)`, outside the target: a name with a `/` is not searched for, only checked.
fn find_program(gh: &str) -> Result<Option<OsString>, wferr::Error> {
    if !gh.contains('/') {
        return Ok(target::which(gh)?);
    }
    let path = Path::new(gh);
    let usable = std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
        && workflow_core::sys_access::executable(path)?;
    Ok(usable.then(|| gh.into()))
}

/// `git worktree list` of `repo_root`; nothing when Git cannot run or takes too long.
fn worktree_listing(repo_root: &Path) -> Result<String, wferr::Error> {
    let mut argv = vec!["git".to_owned()];
    // The seam's arguments are text, so a path that is not UTF-8 goes in as the directory.
    let cwd = match repo_root.to_str() {
        Some(root) => {
            argv.extend(["-C".to_owned(), root.to_owned()]);
            None
        }
        None => Some((repo_root.to_owned(), CwdRepr::Str)),
    };
    argv.extend(["worktree", "list", "--porcelain"].map(str::to_owned));
    let call = SubprocessCall {
        argv,
        cwd,
        env: GitEnv::Inherit,
        input: None,
        text: true,
        check: false,
        timeout: Some(Timeout::Int(30)),
    };
    match subprocess_run(&HostGit::default(), &call) {
        Ok(done) => Ok(match done.stdout {
            Captured::Text(listing) => listing,
            Captured::Bytes(_) => unreachable!("text mode"),
        }),
        Err(GitError::Spawn(_) | GitError::Timeout { .. }) => Ok(String::new()),
        Err(error) => Err(error.into()),
    }
}

/// Refuses a `gh` that the Workflow's own resolver would refuse: one that lies, links resolved, in
/// the repository, one of its worktrees or a temporary directory, or that everybody can write.
/// Otherwise the report would hold whatever a program of the repository printed.
pub fn vet_gh(gh: &str, repo_root: &Path) -> Res<()> {
    let argv: Vec<OsString> = [gh, "pr", "list"].map(OsString::from).into();
    let refuse = |message: String| Err(undecidable(message, &argv, None, Vec::new()));
    let repo_root = py_normalize(repo_root);
    let (resolved, roots, temporary) = match locations(gh, &repo_root) {
        Ok(Some(found)) => found,
        Ok(None) => return refuse("gh is not installed (not found on PATH)".to_owned()),
        Err(error) => return Err(ForgeFailure::Raised(error)),
    };
    let shown = py_repr_str(&path_text(&resolved));
    for (label, places) in [
        ("the repository or a worktree", roots),
        ("the temporary directory", temporary),
    ] {
        if places.iter().any(|place| under(&resolved, place)) {
            return refuse(format!("the resolved gh {shown} is inside {label}"));
        }
    }
    let open = |path: &Path| world_writable(path).map_err(ForgeFailure::Raised);
    if open(&py_parent(&resolved))? || open(&resolved)? {
        return refuse(format!(
            "the resolved gh {shown} is world-writable or in a world-writable directory"
        ));
    }
    Ok(())
}

/// The resolved `gh`, the roots of the repository and its worktrees, and the temporary ones.
type Locations = (PathBuf, Vec<PathBuf>, Vec<PathBuf>);

fn locations(gh: &str, repo_root: &Path) -> Result<Option<Locations>, wferr::Error> {
    let Some(found) = find_program(gh)? else {
        return Ok(None);
    };
    let resolved = py_realpath(Path::new(&found))?;
    let mut roots = vec![py_realpath(repo_root)?];
    for line in splitlines(&worktree_listing(repo_root)?, false) {
        if let Some(path) = line.strip_prefix("worktree ") {
            roots.push(py_realpath(Path::new(path))?);
        }
    }
    let temporary = temp_roots(&workflow_core::forge::Forge {
        git: &HostGit::default(),
        temp: &SystemTempRoot,
        environ: &SystemEnviron,
    })?;
    Ok(Some((resolved, roots, temporary)))
}

// ---------------------------------------------------------------------------
// The implementation over `gh`.
// ---------------------------------------------------------------------------

/// [`Forge`] over the `gh` program.
pub struct GhForge<'a> {
    repository: String,
    runner: Box<Runner<'a>>,
    gh: String,
    /// The checkout that [`Forge::query_pull_requests`] vets `gh` against ([`vet_gh`]): the one
    /// read whose output is reported to the Workflow as evidence.
    pub vet_root: Option<PathBuf>,
}

impl<'a> GhForge<'a> {
    /// `runner` executes an argv that starts with `gh`; `None` runs the real one of `PATH`.
    pub fn new(repository: impl Into<String>, runner: Option<Box<Runner<'a>>>) -> Self {
        GhForge {
            repository: repository.into(),
            runner: runner.unwrap_or_else(|| Box::new(subprocess_runner(None, None))),
            gh: "gh".to_owned(),
            vet_root: None,
        }
    }

    /// Runs `gh` under another name.
    pub fn with_gh(mut self, gh: impl Into<String>) -> Self {
        self.gh = gh.into();
        self
    }

    pub fn with_vet_root(mut self, vet_root: Option<PathBuf>) -> Self {
        self.vet_root = vet_root;
        self
    }

    fn argv(&self, args: &[impl AsRef<OsStr>]) -> Vec<OsString> {
        let args = args.iter().map(|arg| arg.as_ref().to_owned());
        std::iter::once(OsString::from(&self.gh))
            .chain(args)
            .collect()
    }

    /// Runs `argv`; Python catches `OSError` and `TimeoutExpired` there, and nothing else.
    fn run(&self, argv: &[OsString]) -> Res<GitOutput> {
        (self.runner)(argv).map_err(|error| match error {
            GitError::Spawn(_) | GitError::Timeout { .. } => {
                undecidable(format!("gh could not run: {error}"), argv, None, Vec::new())
            }
            other => ForgeFailure::Raised(wferr::Error::Git(other)),
        })
    }

    /// `gh <args> --repo <repository>`, whatever its exit status.
    fn call(&self, args: &[impl AsRef<OsStr>]) -> Res<(Vec<OsString>, GitOutput)> {
        let mut argv = self.argv(args);
        argv.extend(["--repo".into(), OsString::from(&self.repository)]);
        let result = self.run(&argv)?;
        Ok((argv, result))
    }

    /// The standard output of [`Self::call`]; any non-zero exit refuses.
    fn ok(&self, args: &[impl AsRef<OsStr>]) -> Res<(Vec<OsString>, String)> {
        let (argv, result) = self.call(args)?;
        succeeded(argv, &result)
    }

    /// [`Forge::repository_identity`], refused unless it is the policy's repository.
    pub fn verify_repository(&self) -> Res<RepositoryIdentity> {
        let identity = self.repository_identity()?;
        if py_lower(&identity.name_with_owner) != py_lower(&self.repository) {
            return Err(refused(
                ErrorKind::ForgeError,
                format!(
                    "gh resolves {} to {}",
                    self.repository, identity.name_with_owner
                ),
                vec![
                    ("expected", string(&self.repository)),
                    ("actual", string(&identity.name_with_owner)),
                    ("url", string(&identity.url)),
                ],
            ));
        }
        Ok(identity)
    }
}

/// The output of a call that exited 0. The refusal names the two words after `gh`.
fn succeeded(argv: Vec<OsString>, result: &GitOutput) -> Res<(Vec<OsString>, String)> {
    if result.status != 0 {
        let message = format!(
            "gh {} {} failed (exit {})",
            argv[1].to_string_lossy(),
            argv[2].to_string_lossy(),
            result.status
        );
        return Err(undecidable(message, &argv, Some(result), Vec::new()));
    }
    Ok((argv, text(&result.stdout)))
}

/// A page as long as the limit may hold only a part of the list.
fn whole_list(what: &str, argv: &[OsString], records: &[Value], limit: usize) -> Res<()> {
    if records.len() < limit {
        return Ok(());
    }
    let message =
        format!("gh {what} list returned a full page of {limit}; the list may be truncated");
    Err(undecidable(message, argv, None, Vec::new()))
}

impl Forge for GhForge<'_> {
    fn repository(&self) -> &str {
        &self.repository
    }

    fn repository_identity(&self) -> Res<RepositoryIdentity> {
        // `gh repo view` has no `--repo`.
        let argv = self.argv(&[
            "repo",
            "view",
            &self.repository,
            "--json",
            "nameWithOwner,url",
        ]);
        let result = self.run(&argv)?;
        let (argv, out) = succeeded(argv, &result)?;
        let obj = json(&argv, &out, Kind::Dict)?;
        Ok(RepositoryIdentity {
            name_with_owner: str_field(&obj, "nameWithOwner", &argv)?,
            url: str_field(&obj, "url", &argv)?,
        })
    }

    fn list_prs(&self, head: &str) -> Res<Vec<PullRequest>> {
        let limit = pr_list_limit();
        let (argv, out) = self.ok(&[
            "pr",
            "list",
            "--head",
            head,
            "--state",
            "all",
            "--json",
            PR_FIELDS,
            "--limit",
            &limit.to_string(),
        ])?;
        let records = json_list(&argv, &out)?;
        whole_list("pr", &argv, &records, limit)?;
        let prs = records.iter().map(|record| pull_request(&argv, record));
        let prs = prs.collect::<Res<Vec<_>>>()?;
        if prs.iter().any(|pr| pr.head_ref != head) {
            let message = format!("gh pr list --head {head} returned another head");
            return Err(undecidable(message, &argv, None, Vec::new()));
        }
        Ok(prs)
    }

    fn view_pr(&self, number: &PyInt) -> Res<PullRequest> {
        let wanted = digits(number);
        let (argv, out) = self.ok(&["pr", "view", &wanted, "--json", PR_FIELDS])?;
        let pr = pull_request(&argv, &json(&argv, &out, Kind::Dict)?)?;
        if pr.number != *number {
            let message = format!("gh pr view {wanted} returned #{}", digits(&pr.number));
            return Err(undecidable(message, &argv, None, Vec::new()));
        }
        Ok(pr)
    }

    fn create_draft_pr(&self, head: &str, base: &str, title: &str, body: &str) -> Res<PullRequest> {
        let (argv, out) = self.ok(&[
            "pr", "create", "--draft", "--head", head, "--base", base, "--title", title, "--body",
            body,
        ])?;
        let mut lines = splitlines(&out, false).into_iter().map(py_strip);
        let url = lines.rfind(|line| !line.is_empty());
        let Some((url, (repository, number))) =
            url.and_then(|url| Some((url, pull_request_url(url)?)))
        else {
            let message = "gh pr create did not print a pull request URL";
            return Err(undecidable(
                message,
                &argv,
                None,
                vec![("stdout", string(out))],
            ));
        };
        if py_lower(&repository) != py_lower(&self.repository) {
            return Err(refused(
                ErrorKind::ForgeError,
                format!("gh pr create made {url}, outside {}", self.repository),
                vec![
                    ("argv", argv_value(&argv)),
                    ("url", string(url)),
                    ("expected", string(&self.repository)),
                ],
            ));
        }
        let digits =
            int_of_digits(number).map_err(|text| WorkflowError::builtin("ValueError", text))?;
        self.view_pr(&PyInt { neg: false, digits })
    }

    fn mark_ready(&self, number: &PyInt) -> Res<()> {
        self.ok(&["pr", "ready", &digits(number)]).map(drop)
    }

    fn edit_pr(&self, number: &PyInt, title: Option<&str>, body: Option<&str>) -> Res<PullRequest> {
        if title.is_none() && body.is_none() {
            return Err(
                WorkflowError::builtin("ValueError", "edit_pr needs a title or a body").into(),
            );
        }
        let wanted = digits(number);
        let mut args = vec!["pr", "edit", &wanted];
        if let Some(title) = title {
            args.extend(["--title", title]);
        }
        if let Some(body) = body {
            args.extend(["--body", body]);
        }
        let (argv, _) = self.ok(&args)?;
        let pr = self.view_pr(number)?;
        if title.is_some_and(|title| pr.title != title)
            || body.is_some_and(|body| !same_text(&pr.body, body))
        {
            let expected = |value: Option<&str>| value.map_or(Value::None, string);
            return Err(refused(
                ErrorKind::ForgeError,
                format!(
                    "gh pr edit {wanted} did not take: the re-read pull request shows other values"
                ),
                vec![
                    ("argv", argv_value(&argv)),
                    ("title", string(pr.title)),
                    ("body", string(pr.body)),
                    ("expected_title", expected(title)),
                    ("expected_body", expected(body)),
                ],
            ));
        }
        Ok(pr)
    }

    fn merge_squash(&self, number: &PyInt, head: &str, subject: &str, body: &str) -> Res<()> {
        if !is_oid(head) {
            let message = format!(
                "merge_squash needs a full commit id, not {}",
                py_repr_str(head)
            );
            return Err(WorkflowError::builtin("ValueError", message).into());
        }
        self.ok(&[
            "pr",
            "merge",
            &digits(number),
            "--squash",
            "--match-head-commit",
            head,
            "--subject",
            subject,
            "--body",
            body,
        ])
        .map(drop)
    }

    fn pr_checks(&self, number: &PyInt) -> Res<Checks> {
        let wanted = digits(number);
        let (argv, result) = self.call(&["pr", "checks", &wanted, "--json", CHECK_FIELDS])?;
        let out = text(&result.stdout);
        let silent = py_strip(&out).is_empty();
        // Exit 0, 8 and 1 are normal outcomes: all done, some pending, some failed.
        if matches!(result.status, 0 | GH_EXIT_CHECKS_PENDING | 1) && !silent {
            if let Ok(Value::List(records)) = loads(&out) {
                let mut checks = Vec::with_capacity(records.len());
                for record in &records {
                    let check = Check {
                        name: str_field(record, "name", &argv)?,
                        state: str_field(record, "state", &argv)?,
                        bucket: str_field(record, "bucket", &argv)?,
                    };
                    if !CHECK_BUCKETS.contains(&check.bucket.as_str()) {
                        let message = format!(
                            "check {} has the undocumented bucket {}",
                            py_repr_str(&check.name),
                            py_repr_str(&check.bucket)
                        );
                        return Err(undecidable(message, &argv, Some(&result), Vec::new()));
                    }
                    checks.push(check);
                }
                return Ok(Checks::Checks(checks));
            }
        }
        if result.status == 1 && silent && text(&result.stderr).contains(NO_CHECKS_MESSAGE) {
            return Ok(Checks::NoChecks);
        }
        let message = format!(
            "gh pr checks {wanted} is undecidable (exit {})",
            result.status
        );
        Err(undecidable(message, &argv, Some(&result), Vec::new()))
    }

    fn query_pull_requests(&self, commit: &str) -> Res<String> {
        // The Workflow compares this argv as it is, so `--repo` stands where it puts it.
        let argv = self.argv(&[
            "pr",
            "list",
            "--repo",
            &self.repository,
            "--state",
            "all",
            "--search",
            commit,
            "--limit",
            &REPORT_QUERY_LIMIT.to_string(),
            "--json",
            REPORT_QUERY_FIELDS,
        ]);
        if let Some(root) = &self.vet_root {
            vet_gh(&self.gh, root)?;
        }
        let result = self.run(&argv)?;
        succeeded(argv, &result).map(|(_, out)| out)
    }

    fn commit_runs(&self, commit: &str, branch: &str, workflow: &str) -> Res<Vec<Run>> {
        let limit = pr_list_limit();
        let (argv, out) = self.ok(&[
            "run",
            "list",
            "--commit",
            commit,
            "--branch",
            branch,
            "--event",
            "push",
            "--workflow",
            workflow,
            "--json",
            RUN_FIELDS,
            "--limit",
            &limit.to_string(),
        ])?;
        let records = json_list(&argv, &out)?;
        whole_list("run", &argv, &records, limit)?;
        let run = |record: &Value| {
            Ok(Run {
                id: int_field(record, "databaseId", &argv)?,
                workflow: str_field(record, "workflowName", &argv)?,
                status: str_field(record, "status", &argv)?,
                conclusion: optional_str_field(record, "conclusion", &argv)?,
                attempt: int_field(record, "attempt", &argv)?,
                url: str_field(record, "url", &argv)?,
            })
        };
        records.iter().map(run).collect()
    }

    fn view_release(&self, tag: &str) -> Res<Option<Release>> {
        let (argv, result) = self.call(&["release", "view", tag, "--json", RELEASE_FIELDS])?;
        let out = text(&result.stdout);
        if result.status == 1
            && py_strip(&out).is_empty()
            && text(&result.stderr).contains(RELEASE_NOT_FOUND_MESSAGE)
        {
            return Ok(None);
        }
        if result.status != 0 {
            let message = format!("gh release view {tag} failed (exit {})", result.status);
            return Err(undecidable(message, &argv, Some(&result), Vec::new()));
        }
        let obj = json(&argv, &out, Kind::Dict)?;
        let mut assets = Vec::new();
        if let Value::List(records) = field(&obj, "assets", Kind::List, &argv)? {
            for asset in records {
                assets.push(ReleaseAsset {
                    name: str_field(asset, "name", &argv)?,
                    size: int_field(asset, "size", &argv)?,
                });
            }
        }
        let release = Release {
            tag: str_field(&obj, "tagName", &argv)?,
            is_draft: bool_field(&obj, "isDraft", &argv)?,
            url: str_field(&obj, "url", &argv)?,
            assets,
        };
        if release.tag != tag {
            let message = format!("gh release view {tag} returned {}", release.tag);
            return Err(undecidable(message, &argv, None, Vec::new()));
        }
        Ok(Some(release))
    }

    fn create_release(&self, tag: &str, files: &[&Path], title: &str, notes: &str) -> Res<()> {
        let mut args: Vec<OsString> = ["release", "create", tag].map(OsString::from).into();
        args.extend(paths(files));
        args.extend(["--verify-tag", "--title", title, "--notes", notes].map(OsString::from));
        self.ok(&args).map(drop)
    }

    fn upload_assets(&self, tag: &str, files: &[&Path]) -> Res<()> {
        let release = self.view_release(tag)?;
        if !release.as_ref().is_some_and(|release| release.is_draft) {
            let why = if release.is_none() {
                "no such release"
            } else {
                "it is not a draft"
            };
            return Err(refused(
                ErrorKind::ForgeError,
                format!("refusing to upload to {tag}: {why}"),
                vec![
                    ("tag", string(tag)),
                    ("exists", Value::Bool(release.is_some())),
                ],
            ));
        }
        let mut args: Vec<OsString> = ["release", "upload", tag].map(OsString::from).into();
        args.extend(paths(files));
        self.ok(&args).map(drop)
    }

    fn publish_draft(&self, tag: &str) -> Res<()> {
        self.ok(&["release", "edit", tag, "--draft=false"])
            .map(drop)
    }

    fn download_assets(&self, tag: &str, directory: &Path) -> Res<()> {
        let mut args: Vec<OsString> = ["release", "download", tag, "--dir"]
            .map(OsString::from)
            .into();
        args.extend(paths(&[directory]));
        self.ok(&args).map(drop)
    }
}

/// `str(path)` of each.
fn paths(files: &[&Path]) -> impl Iterator<Item = OsString> {
    let files: Vec<OsString> = files.iter().map(|file| py_normalize(file).into()).collect();
    files.into_iter()
}

// ---------------------------------------------------------------------------
// The registry of git hosts.
// ---------------------------------------------------------------------------

/// What a git host adapter declares that it can do.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForgeCapabilities {
    pub pull_requests: bool,
    pub draft_pull_requests: bool,
    pub squash_merge: bool,
    pub check_reports: bool,
    pub releases_with_assets: bool,
}

/// Builds the [`Forge`] of a repository from its name, the runner and the checkout to vet against.
pub type Implementation =
    for<'a> fn(&str, Option<Box<Runner<'a>>>, Option<PathBuf>) -> Box<dyn Forge + 'a>;

/// One registered git host.
#[derive(Clone, Copy, Debug)]
pub struct ForgeAdapter {
    /// The repository policy's `forge.kind`.
    pub kind: &'static str,
    pub implementation: Implementation,
    pub capabilities: ForgeCapabilities,
}

fn github<'a>(
    repository: &str,
    runner: Option<Box<Runner<'a>>>,
    vet_root: Option<PathBuf>,
) -> Box<dyn Forge + 'a> {
    Box::new(GhForge::new(repository, runner).with_vet_root(vet_root))
}

pub const GITHUB: ForgeAdapter = ForgeAdapter {
    kind: "github",
    implementation: github,
    capabilities: ForgeCapabilities {
        pull_requests: true,
        draft_pull_requests: true,
        squash_merge: true,
        check_reports: true,
        releases_with_assets: true,
    },
};

/// Every git host, sorted by `kind`.
pub const FORGES: &[ForgeAdapter] = &[GITHUB];

/// The adapter registered for `kind`, or `ForgeKindUnregisteredError`.
pub fn adapter_for(kind: &str) -> Result<&'static ForgeAdapter, ControllerError> {
    FORGES
        .iter()
        .find(|adapter| adapter.kind == kind)
        .ok_or_else(|| {
            let registered: Vec<String> = FORGES.iter().map(|a| a.kind.to_owned()).collect();
            let message = format!(
                "no git host adapter is registered for forge kind {}; registered: {}",
                py_repr_str(kind),
                py_repr_list(&registered)
            );
            ControllerError::new(ErrorKind::ForgeKindUnregisteredError, message).with_evidence(
                vec![
                    ("kind".to_owned(), string(kind)),
                    (
                        "registered".to_owned(),
                        Value::List(registered.into_iter().map(string).collect()),
                    ),
                ],
            )
        })
}
