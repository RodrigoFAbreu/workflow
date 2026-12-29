//! Port of `controller/repo_policy.py`: the repository policy.
//!
//! A target repository opts into milestone branches and releases by committing [`POLICY_PATH`].
//! The policy is read from a committed tree, never from the working tree, so an uncommitted edit
//! changes nothing. An absent file means that both switches are off. A file that is present but
//! not admissible is refused, never ignored, and so is a read that Git cannot decide.
//!
//! [`parse_policy`] names the first rule that the file breaks, so the order of the checks is part
//! of the behaviour.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::Path;

use workflow_core::errors::WorkflowError;
use workflow_core::git::{GitOutput, Timeout};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::py_normalize;
use workflow_core::pyfmt::{
    decode_utf8_strict, int_of_digits, py_repr_bytes, py_repr_list, py_repr_str, py_strip,
};
use workflow_core::pyjson::LoadsError;
use workflow_core::wferr;

use crate::conventional_commit;
use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::{run, Call, Input};
use crate::gitrepo::{git_environ, Work};
use crate::pytoml::{self, TomlError};
use crate::value::{loads_with_pairs_hook, HookError, Value};
use crate::version::{is_semver, value_error};

/// What a function of this module raises: an `InvalidRepositoryPolicyError`, or another Python
/// exception that the module lets through, such as the `OSError` of a missing `git`.
pub use crate::gitrepo::GitRepoError as PolicyError;

type Res<T> = Result<T, PolicyError>;

/// Where the policy lives, relative to the repository root.
pub const POLICY_PATH: &str = ".workflow-controller/policy.json";
pub const SCHEMA_VERSION: i64 = 1;

/// The text of `WORK_ITEM_ID_RE`; [`is_work_item_id`] is its `fullmatch`.
pub const WORK_ITEM_ID_PATTERN: &str = "^[a-z0-9][a-z0-9_-]{0,63}$";

/// The closed set of placeholders, sorted. Each templated field admits some of them.
pub const PLACEHOLDERS: &[&str] = &[
    "artifact",
    "commit",
    "release_notes",
    "tag",
    "version",
    "work_item_id",
];

/// Ids that a branch format is rendered with. An id has no `.`, `/`, `@` or `{`, so the text
/// around it decides every rule of Git but one: a component that ends in `.lock`, which only a
/// part of the word "lock" can complete.
const SAMPLE_WORK_ITEM_IDS: &[&str] = &[
    "a",
    "0",
    "z9",
    "a-",
    "a_",
    "0-_z",
    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
    "l",
    "lo",
    "loc",
    "lock",
    "o",
    "oc",
    "ock",
    "c",
    "ck",
    "k",
];
/// Versions that a tag format is rendered with.
const SAMPLE_VERSIONS: &[&str] = &["0.0.0", "1.2.3", "10.20.30"];

pub const VERSION_SOURCES: &[&str] = &["pyproject"];
pub const VERSION_SCHEMES: &[&str] = &["semver"];
pub const COMMAND_KINDS: &[&str] = &["command"];
pub const PUBLICATION_KINDS: &[&str] = &["github_release"];
pub const FORGE_KINDS: &[&str] = &["github"];
/// The version is read from a version source, and a change of it releases.
pub const TRIGGER_VERSION_CHANGE: &str = "version_change";
/// The version follows from the release tags and the commit types since the last one.
pub const TRIGGER_CONVENTIONAL_COMMIT: &str = "conventional_commit";
pub const RELEASE_TRIGGERS: &[&str] = &[TRIGGER_CONVENTIONAL_COMMIT, TRIGGER_VERSION_CHANGE];
pub const MERGE_METHOD_MERGE: &str = "merge";
pub const MERGE_METHOD_SQUASH: &str = "squash";
pub const MERGE_METHODS: &[&str] = &[MERGE_METHOD_MERGE, MERGE_METHOD_SQUASH];
/// The default of `release_workflow`: the workflow file whose trunk run publishes the release.
pub const DEFAULT_RELEASE_WORKFLOW: &str = "main.yml";

// What each templated field admits, sorted.
const BRANCH_FORMAT: &[&str] = &["work_item_id"];
const BUILD: &[&str] = &["commit", "tag", "version"];
const VERIFY: &[&str] = &["artifact", "commit", "tag", "version"];
const ARTIFACTS: &[&str] = &["version"];
const PUBLICATION: &[&str] = &["commit", "tag", "version"];
const PUBLICATION_NOTES: &[&str] = &["commit", "release_notes", "tag", "version"];
const RELEASE_NOTES_PATH: &[&str] = &["work_item_id"];

/// `InvalidRepositoryPolicyError` with its evidence; `extra` follows the common keys.
fn refuse_with(
    problem: impl Into<String>,
    field: Option<&str>,
    extra: Vec<(&str, Value)>,
) -> PolicyError {
    let problem = problem.into();
    let place = field.map_or(String::new(), |field| format!("{field}: "));
    let mut evidence = vec![
        ("path", Value::Str(POLICY_PATH.to_owned())),
        (
            "field",
            field.map_or(Value::None, |field| Value::Str(field.to_owned())),
        ),
        ("problem", Value::Str(problem.clone())),
    ];
    evidence.extend(extra);
    ControllerError::new(
        ErrorKind::InvalidRepositoryPolicyError,
        format!("{POLICY_PATH}: {place}{problem}"),
    )
    .with_evidence(
        evidence
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
    .into()
}

fn refuse(problem: impl Into<String>, field: &str) -> PolicyError {
    refuse_with(problem, Some(field), Vec::new())
}

/// `repr(sorted(names))`.
fn listed<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> String {
    let mut names: Vec<String> = names
        .into_iter()
        .map(|name| name.as_ref().to_owned())
        .collect();
    names.sort();
    py_repr_list(&names)
}

/// `bytes.decode("utf-8", "replace").strip()`.
fn stripped(data: &[u8]) -> String {
    py_strip(&String::from_utf8_lossy(data)).to_owned()
}

// ---------------------------------------------------------------------------
// The patterns, each a whole match.
// ---------------------------------------------------------------------------

/// `WORK_ITEM_ID_RE.fullmatch(text)`.
pub fn is_work_item_id(text: &str) -> bool {
    let mut bytes = text.bytes();
    let start = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    text.len() <= 64
        && bytes.next().is_some_and(start)
        && bytes.all(|b| start(b) || matches!(b, b'_' | b'-'))
}

fn is_forge_repository(text: &str) -> bool {
    let Some((owner, name)) = text.split_once('/') else {
        return false;
    };
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && owner.bytes().all(word)
        && (1..=100).contains(&name.len())
        && name.bytes().all(|b| word(b) || matches!(b, b'.' | b'_'))
}

fn is_remote(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_env_name(text: &str) -> bool {
    !text.starts_with(|c: char| c.is_ascii_digit())
        && !text.is_empty()
        && text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `conventional_commit.TYPE_RE.fullmatch(text)`.
fn is_commit_type(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_lowercase())
}

fn is_commit(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// ---------------------------------------------------------------------------
// Templates.
// ---------------------------------------------------------------------------

enum Part<'a> {
    Literal(&'a str),
    Placeholder(&'a str),
}

/// The matches of `\{([^{}]*)\}` and the text between them.
fn parts(template: &str) -> Vec<Part<'_>> {
    let mut parts = Vec::new();
    // `start`: where the pending literal text begins; `from`: where to look for the next brace.
    let (mut start, mut from) = (0, 0);
    while let Some(open) = template[from..].find('{').map(|at| from + at) {
        let inside = open + 1;
        let Some(next) = template[inside..].find(['{', '}']).map(|at| inside + at) else {
            break;
        };
        if template.as_bytes()[next] == b'{' {
            from = next;
            continue;
        }
        parts.push(Part::Literal(&template[start..open]));
        parts.push(Part::Placeholder(&template[inside..next]));
        start = next + 1;
        from = start;
    }
    parts.push(Part::Literal(&template[start..]));
    parts
}

fn placeholder_names(template: &str) -> Vec<&str> {
    let names = parts(template).into_iter().filter_map(|part| match part {
        Part::Placeholder(name) => Some(name),
        Part::Literal(_) => None,
    });
    names.collect()
}

/// The names of the placeholders of `template`, in order. Refuses a stray brace, an unknown
/// placeholder, and one that is not in `allowed`.
pub fn template_placeholders<'a>(
    template: &'a str,
    field: &str,
    allowed: &[&str],
) -> Res<Vec<&'a str>> {
    let shown = py_repr_str(template);
    let stray = |part: &Part| matches!(part, Part::Literal(text) if text.contains(['{', '}']));
    if parts(template).iter().any(stray) {
        return Err(refuse(format!("{shown} has an unmatched brace"), field));
    }
    let names = placeholder_names(template);
    for name in &names {
        if !PLACEHOLDERS.contains(name) {
            let problem = format!(
                "{shown} uses the unknown placeholder {{{name}}}; the known placeholders are {}",
                listed(PLACEHOLDERS)
            );
            return Err(refuse(problem, field));
        }
        if !allowed.contains(name) {
            let problem = format!(
                "{shown} uses {{{name}}}, which this field does not admit (it admits {})",
                listed(allowed)
            );
            return Err(refuse(problem, field));
        }
    }
    Ok(names)
}

/// `template` with each `{name}` replaced by its value. A missing value is a `KeyError`.
pub fn render(template: &str, values: &[(&str, &str)]) -> Result<String, WorkflowError> {
    let mut out = String::new();
    for part in parts(template) {
        match part {
            Part::Literal(text) => out.push_str(text),
            Part::Placeholder(name) => match values.iter().find(|(key, _)| *key == name) {
                Some((_, value)) => out.push_str(value),
                None => return Err(WorkflowError::builtin("KeyError", py_repr_str(name))),
            },
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Git ref-format checks.
// ---------------------------------------------------------------------------

/// Runs `git` as `subprocess.run(argv, capture_output=True)` does: this process's standard input,
/// and no time limit. The environment is that of a command that reads; `LC_ALL=C` can be added.
fn call_git(args: Vec<OsString>, c_locale: bool) -> Res<GitOutput> {
    let mut argv: Vec<OsString> = vec!["git".into()];
    argv.extend(args);
    let mut env = git_environ(Work::Read);
    if c_locale {
        env.insert("LC_ALL".into(), "C".into());
    }
    run(&Call {
        argv: &argv,
        env: &env,
        cwd: None,
        input: Input::Inherit,
        timeout: Timeout::Float(f64::INFINITY),
        is_the_users: false,
    })
    .map_err(|error| PolicyError::Raised(wferr::Error::Git(error)))
}

/// Runs `git check-ref-format`: true for exit 0, false for exactly the `invalid` outcome (exit
/// status and, when given, a part of the error output), a refusal for anything else.
fn check_ref_format(args: &[String], invalid: (i32, Option<&str>)) -> Res<bool> {
    let mut argv: Vec<OsString> = vec!["check-ref-format".into()];
    argv.extend(args.iter().map(OsString::from));
    let result = call_git(argv, true)?;
    if result.status == 0 {
        return Ok(true);
    }
    let (status, part) = invalid;
    let has = |part: &str| {
        let mut windows = result.stderr.windows(part.len());
        windows.any(|window| window == part.as_bytes())
    };
    if result.status == status && part.is_none_or(has) {
        return Ok(false);
    }
    let problem = format!(
        "git check-ref-format {} is undecidable (exit {}): {}",
        py_repr_list(args),
        result.status,
        stripped(&result.stderr)
    );
    Err(refuse_with(problem, None, Vec::new()))
}

fn valid_branch(name: &str) -> Res<bool> {
    // `--branch` expands `@{-1}` to another name, which is the branch of the moment.
    if name.contains("@{") {
        return Ok(false);
    }
    let invalid = (128, Some("is not a valid branch name"));
    check_ref_format(&["--branch".to_owned(), name.to_owned()], invalid)
}

fn valid_tag(name: &str) -> Res<bool> {
    // Valid in a ref, but it reads as an option: `git tag` refuses it too.
    if name.starts_with('-') {
        return Ok(false);
    }
    check_ref_format(&[format!("refs/tags/{name}")], (1, None))
}

// ---------------------------------------------------------------------------
// Version sources and schemes.
// ---------------------------------------------------------------------------

/// The static `[project].version` in the text of a `pyproject.toml`, or a `ValueError`.
fn pyproject_version(text: &str, place: &str) -> Result<String, WorkflowError> {
    let data = pytoml::loads(text).map_err(|error| match error {
        TomlError::Decode(message) => value_error(format!("{place} is not valid TOML: {message}")),
        other => other.into(),
    })?;
    let Some(project @ Value::Dict(_)) = data.get("project") else {
        return Err(value_error(format!("{place} has no [project] table")));
    };
    let is_static = match project.get("dynamic") {
        None => true,
        Some(Value::List(names)) => !names.contains(&Value::Str("version".to_owned())),
        Some(_) => false,
    };
    if !is_static {
        return Err(value_error(format!(
            "{place} declares a dynamic version; the pyproject version source requires a static \
             [project].version"
        )));
    }
    match project.get("version") {
        Some(Value::Str(version)) => Ok(version.clone()),
        _ => Err(value_error(format!(
            "{place} declares no static [project].version"
        ))),
    }
}

/// The three numbers of a version, ordered as numbers of any size.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct VersionKey([(usize, String); 3]);

impl VersionKey {
    /// The numbers as decimal texts.
    pub fn numbers(&self) -> [&str; 3] {
        [0, 1, 2].map(|index| self.0[index].1.as_str())
    }
}

fn semver_key(version: &str) -> Result<VersionKey, WorkflowError> {
    if !is_semver(version) {
        return Err(value_error(format!(
            "{} is not MAJOR.MINOR.PATCH",
            py_repr_str(version)
        )));
    }
    let mut key = VersionKey(Default::default());
    for (slot, part) in key.0.iter_mut().zip(version.split('.')) {
        let digits = int_of_digits(part).map_err(value_error)?;
        *slot = (digits.len(), digits);
    }
    Ok(key)
}

fn version_of_tag(tag_format: &str, tag: &str) -> Option<String> {
    let (prefix, suffix) = tag_format.split_once("{version}")?;
    if tag.len() <= prefix.len() + suffix.len() {
        return None;
    }
    let version = tag.strip_prefix(prefix)?.strip_suffix(suffix)?;
    semver_key(version).ok()?;
    Some(version.to_owned())
}

// ---------------------------------------------------------------------------
// The parsed policy.
// ---------------------------------------------------------------------------

/// Texts by name, in the order of the file.
pub type Table = Vec<(String, String)>;

/// A `command` adapter: an argv and extra environment, both templated, run without a shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Command {
    pub argv: Vec<String>,
    pub env: Table,
}

impl Command {
    pub fn render(&self, values: &[(&str, &str)]) -> Result<(Vec<String>, Table), WorkflowError> {
        let argv = self.argv.iter().map(|arg| render(arg, values));
        let argv = argv.collect::<Result<_, _>>()?;
        let env = self
            .env
            .iter()
            .map(|(name, value)| Ok((name.clone(), render(value, values)?)));
        Ok((argv, env.collect::<Result<_, WorkflowError>>()?))
    }
}

/// Where the notes section of a milestone lives: a path template and the text of the heading.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReleaseNotes {
    pub path: String,
    pub heading: String,
}

impl ReleaseNotes {
    pub fn path_for(&self, work_item_id: &str) -> Result<String, WorkflowError> {
        render(&self.path, &[("work_item_id", work_item_id)])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MilestoneBranches {
    pub enabled: bool,
    pub branch_format: String,
    pub draft: bool,
    pub ready_requires_green_checks: bool,
    /// One of [`MERGE_METHODS`].
    pub merge_method: String,
    pub release_notes: Option<ReleaseNotes>,
    /// The Controller squash-merges the accepted pull request itself, then waits for the release.
    pub auto_merge: bool,
    /// The file under `.github/workflows/` that the release wait looks for.
    pub release_workflow: String,
}

impl MilestoneBranches {
    pub fn branch_name(&self, work_item_id: &str) -> Result<String, WorkflowError> {
        render(&self.branch_format, &[("work_item_id", work_item_id)])
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Release {
    pub enabled: bool,
    /// One of [`RELEASE_TRIGGERS`].
    pub trigger: String,
    /// `None`, as is the path, when the tags are the version.
    pub version_source_kind: Option<String>,
    pub version_source_path: Option<String>,
    pub version_scheme: String,
    pub tag_format: String,
    pub abandoned_tags: Vec<String>,
    pub build: Command,
    pub verify: Command,
    pub artifact_paths: Vec<String>,
    pub checksums: String,
    pub publication_kind: String,
    pub publication_title: String,
    pub publication_notes: String,
    /// The bump of each commit type; empty under `version_change`, as is the next one.
    pub change_types: Table,
    /// The bump of a trunk commit whose subject cannot be classified.
    pub bump_overrides: Table,
}

impl Release {
    /// The version that the text of the version source declares, or a `ValueError`.
    pub fn read_version(&self, text: &str) -> Result<String, WorkflowError> {
        if self.version_source_kind.is_none() {
            return Err(value_error(no_version_source(&self.trigger)));
        }
        let place = self.version_source_path.as_deref().unwrap_or("None");
        let version = pyproject_version(text, place)?;
        self.version_key(&version)?;
        Ok(version)
    }

    /// The key that orders versions, or a `ValueError`.
    pub fn version_key(&self, version: &str) -> Result<VersionKey, WorkflowError> {
        semver_key(version)
    }

    pub fn tag_for(&self, version: &str) -> Result<String, WorkflowError> {
        render(&self.tag_format, &[("version", version)])
    }

    /// The version that `tag` names, or `None` when it does not render from the tag format.
    pub fn version_of_tag(&self, tag: &str) -> Option<String> {
        version_of_tag(&self.tag_format, tag)
    }

    /// Whether the notes template holds `{release_notes}`: the release takes the milestones' notes.
    pub fn uses_release_notes(&self) -> bool {
        placeholder_names(&self.publication_notes).contains(&"release_notes")
    }
}

/// An admissible policy: the committed bytes, their SHA-256 and the validated values.
#[derive(Clone, Debug)]
pub struct RepositoryPolicy {
    pub raw: Vec<u8>,
    pub sha256: String,
    /// The whole document.
    pub data: Value,
    pub trunk_branch: String,
    pub trunk_remote: String,
    pub forge_kind: String,
    pub forge_repository: String,
    pub milestone_branches: MilestoneBranches,
    pub release: Release,
}

fn no_version_source(trigger: &str) -> String {
    format!(
        "the release trigger is {}: the version is derived from the release tags, not read from a \
         version source",
        py_repr_str(trigger)
    )
}

/// The switch of the Controller's runtime. No policy: off.
pub fn milestone_branches_enabled(policy: Option<&RepositoryPolicy>) -> bool {
    policy.is_some_and(|policy| policy.milestone_branches.enabled)
}

/// The switch of the release transaction. No policy: off.
pub fn release_enabled(policy: Option<&RepositoryPolicy>) -> bool {
    policy.is_some_and(|policy| policy.release.enabled)
}

// ---------------------------------------------------------------------------
// Validation.
// ---------------------------------------------------------------------------

/// An object with exactly the `required` keys and any of the `optional` ones.
struct Section<'a>(&'a Value);

impl<'a> Section<'a> {
    /// The value of a required key.
    fn at(&self, key: &str) -> &'a Value {
        self.0.get(key).expect("a required key")
    }

    fn get(&self, key: &str) -> Option<&'a Value> {
        self.0.get(key)
    }
}

fn object<'a>(
    value: &'a Value,
    field: &str,
    required: &[&str],
    optional: &[&str],
) -> Res<Section<'a>> {
    let Value::Dict(items) = value else {
        let problem = format!("must be a JSON object, not {}", value.type_name());
        return Err(refuse(problem, field));
    };
    let known = || required.iter().chain(optional);
    let unknown: Vec<&str> = items
        .iter()
        .map(|(key, _)| key.as_str())
        .filter(|key| !known().any(|name| name == key))
        .collect();
    if !unknown.is_empty() {
        let problem = format!(
            "unknown key(s) {}; the known keys are {}",
            listed(unknown),
            listed(known())
        );
        return Err(refuse(problem, field));
    }
    let missing: Vec<&&str> = required
        .iter()
        .filter(|name| value.get(name).is_none())
        .collect();
    if !missing.is_empty() {
        let problem = format!("missing required key(s) {}", listed(missing));
        return Err(refuse(problem, field));
    }
    Ok(Section(value))
}

fn string<'a>(value: &'a Value, field: &str) -> Res<&'a str> {
    match value {
        Value::Str(text) if !text.is_empty() => Ok(text),
        _ => {
            let problem = format!("must be a non-empty string, not {}", value.py_repr()?);
            Err(refuse(problem, field))
        }
    }
}

fn boolean(value: &Value, field: &str) -> Res<bool> {
    match value {
        Value::Bool(value) => Ok(*value),
        _ => {
            let problem = format!("must be true or false, not {}", value.py_repr()?);
            Err(refuse(problem, field))
        }
    }
}

fn kind(value: &Value, field: &str, known: &[&str]) -> Res<String> {
    let kind = string(value, field)?;
    if !known.contains(&kind) {
        let problem = format!(
            "unknown kind {}; the known kinds are {}",
            py_repr_str(kind),
            listed(known)
        );
        return Err(refuse(problem, field));
    }
    Ok(kind.to_owned())
}

/// Refuses a path that is not normalised, relative and inside the repository.
fn check_relative_path(text: &str, field: &str) -> Res<()> {
    // An absolute path starts with an empty part.
    if text.contains('\\') || text.split('/').any(|part| matches!(part, "" | "." | "..")) {
        let problem = format!(
            "{} must be a normalised relative path inside the repository",
            py_repr_str(text)
        );
        return Err(refuse(problem, field));
    }
    Ok(())
}

fn string_list(value: &Value, field: &str) -> Res<Vec<String>> {
    let items = match value {
        Value::List(items) if !items.is_empty() => items,
        _ => {
            let problem = format!(
                "must be a non-empty list of strings, not {}",
                value.py_repr()?
            );
            return Err(refuse(problem, field));
        }
    };
    let texts = items
        .iter()
        .enumerate()
        .map(|(index, item)| Ok(string(item, &format!("{field}[{index}]"))?.to_owned()));
    texts.collect()
}

fn has_duplicates(texts: &[String]) -> bool {
    texts.iter().collect::<BTreeSet<_>>().len() != texts.len()
}

/// Whether some work item's branch is `trunk`, or a component prefix or extension of it, which
/// Git cannot create next to it. Decided over the whole alphabet of the ids, not sampled.
fn branch_format_can_hit_trunk(prefix: &str, suffix: &str, trunk: &str) -> bool {
    let components = trunk.match_indices('/').map(|(at, _)| &trunk[..at]);
    for candidate in std::iter::once(trunk).chain(components) {
        let id = candidate
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix));
        if id.is_some_and(is_work_item_id) {
            return true;
        }
    }
    let head = format!("{trunk}/");
    if prefix.starts_with(&head) {
        return true;
    }
    let Some(rest) = head.strip_prefix(prefix) else {
        return false;
    };
    // An id holds no "/", so the one that ends `rest` comes from the suffix.
    (1..rest.len())
        .filter_map(|at| rest.split_at_checked(at))
        .any(|(id, after)| is_work_item_id(id) && suffix.starts_with(after))
}

fn check_branch_format(branch_format: &str, trunk: &str) -> Res<()> {
    let field = "milestone_branches.branch_format";
    let shown = py_repr_str(branch_format);
    if template_placeholders(branch_format, field, BRANCH_FORMAT)? != ["work_item_id"] {
        let problem = format!("{shown} must contain {{work_item_id}} exactly once");
        return Err(refuse(problem, field));
    }
    for id in SAMPLE_WORK_ITEM_IDS {
        let name = render(branch_format, &[("work_item_id", id)])?;
        if !valid_branch(&name)? {
            let problem = format!(
                "{shown} renders {} for work item {}, which is not a valid branch name",
                py_repr_str(&name),
                py_repr_str(id)
            );
            return Err(refuse(problem, field));
        }
    }
    let (prefix, suffix) = branch_format
        .split_once("{work_item_id}")
        .expect("the placeholder found above");
    if branch_format_can_hit_trunk(prefix, suffix, trunk) {
        let problem = format!(
            "{shown} can render the trunk branch {}, or a name nested with it",
            py_repr_str(trunk)
        );
        return Err(refuse(problem, field));
    }
    Ok(())
}

fn check_tag_format(tag_format: &str) -> Res<()> {
    let field = "release.tag_format";
    let shown = py_repr_str(tag_format);
    if template_placeholders(tag_format, field, PLACEHOLDERS)? != ["version"] {
        let problem = format!(
            "{shown} is not invertible: it must contain {{version}} exactly once and no other \
             placeholder"
        );
        return Err(refuse(problem, field));
    }
    for version in SAMPLE_VERSIONS {
        let tag = render(tag_format, &[("version", version)])?;
        if !valid_tag(&tag)? {
            let problem = format!(
                "{shown} renders {} for version {version}, which is not a valid tag name",
                py_repr_str(&tag)
            );
            return Err(refuse(problem, field));
        }
    }
    Ok(())
}

fn command(value: &Value, field: &str, allowed: &[&str]) -> Res<Command> {
    let entry = object(value, field, &["kind", "argv"], &["env"])?;
    kind(entry.at("kind"), &format!("{field}.kind"), COMMAND_KINDS)?;
    let argv = string_list(entry.at("argv"), &format!("{field}.argv"))?;
    for (index, arg) in argv.iter().enumerate() {
        template_placeholders(arg, &format!("{field}.argv[{index}]"), allowed)?;
    }
    let env_field = format!("{field}.env");
    let mut env = Table::new();
    match entry.get("env") {
        None => {}
        Some(Value::Dict(items)) => {
            for (name, template) in items {
                if !is_env_name(name) {
                    let problem =
                        format!("{} is not an environment variable name", py_repr_str(name));
                    return Err(refuse(problem, &env_field));
                }
                let place = format!("{env_field}.{name}");
                let template = string(template, &place)?;
                template_placeholders(template, &place, allowed)?;
                env.push((name.clone(), template.to_owned()));
            }
        }
        Some(other) => {
            let problem = format!("must be a JSON object, not {}", other.py_repr()?);
            return Err(refuse(problem, &env_field));
        }
    }
    Ok(Command { argv, env })
}

fn load_json(raw: &[u8]) -> Res<Value> {
    let refuse = |problem: String| refuse_with(problem, None, Vec::new());
    let text = decode_utf8_strict(raw).map_err(|e| refuse(format!("is not UTF-8: {e}")))?;
    let read = loads_with_pairs_hook(&text, |pairs| {
        let mut seen = BTreeSet::new();
        for (key, _) in &pairs {
            if !seen.insert(key.as_str()) {
                return Err(refuse(format!("duplicate key {}", py_repr_str(key))));
            }
        }
        Ok(Value::Dict(pairs))
    });
    read.map_err(|error| match error {
        HookError::Hook(refusal) => refusal,
        // Python lets this one through: it is no `JSONDecodeError`.
        HookError::Loads(LoadsError::Value(message)) => value_error(message).into(),
        // `OutOfDomain`: Python reads it, this port does not, so it must refuse.
        HookError::Loads(error) => refuse(format!("is not valid JSON: {error}")),
    })
}

/// Validates the exact bytes of a policy; the refusal names the first rule that they break.
pub fn parse_policy(raw: &[u8]) -> Res<RepositoryPolicy> {
    let data = load_json(raw)?;
    let top = object(
        &data,
        "(top level)",
        &[
            "schema_version",
            "trunk",
            "forge",
            "milestone_branches",
            "release",
        ],
        &[],
    )?;
    let schema_version = top.at("schema_version");
    // Not `==`: `true` and `1.0` are equal to 1.
    if !matches!(schema_version, Value::Int(n) if *n == SCHEMA_VERSION.to_string()) {
        let problem = format!(
            "unsupported schema_version {}; this Controller reads schema_version {SCHEMA_VERSION}",
            schema_version.py_repr()?
        );
        return Err(refuse(problem, "schema_version"));
    }

    let trunk = object(top.at("trunk"), "trunk", &["branch", "remote"], &[])?;
    let trunk_branch = string(trunk.at("branch"), "trunk.branch")?;
    if !valid_branch(trunk_branch)? {
        let problem = format!("{} is not a valid branch name", py_repr_str(trunk_branch));
        return Err(refuse(problem, "trunk.branch"));
    }
    let trunk_remote = string(trunk.at("remote"), "trunk.remote")?;
    if !is_remote(trunk_remote) {
        let problem = format!("{} is not a remote name", py_repr_str(trunk_remote));
        return Err(refuse(problem, "trunk.remote"));
    }

    let forge = object(top.at("forge"), "forge", &["kind", "repository"], &[])?;
    let forge_kind = kind(forge.at("kind"), "forge.kind", FORGE_KINDS)?;
    let forge_repository = string(forge.at("repository"), "forge.repository")?;
    let dots = |text: &str| text.ends_with("/.") || text.ends_with("/..");
    if !is_forge_repository(forge_repository) || dots(forge_repository) {
        let problem = format!("{} is not OWNER/NAME", py_repr_str(forge_repository));
        return Err(refuse(problem, "forge.repository"));
    }

    let milestone_branches = parse_milestone_branches(top.at("milestone_branches"), trunk_branch)?;
    let release = parse_release(top.at("release"))?;
    // Only a squash commit carries the pull request title to the trunk.
    if release.enabled
        && milestone_branches.enabled
        && release.trigger == TRIGGER_CONVENTIONAL_COMMIT
        && milestone_branches.merge_method != MERGE_METHOD_SQUASH
    {
        let problem = format!(
            "must be {} when milestone branches and releases are both enabled with the {} \
             trigger: only a squash commit carries the pull request title to the trunk",
            py_repr_str(MERGE_METHOD_SQUASH),
            py_repr_str(TRIGGER_CONVENTIONAL_COMMIT)
        );
        return Err(refuse(
            problem,
            "milestone_branches.pull_request.merge_method",
        ));
    }
    Ok(RepositoryPolicy {
        raw: raw.to_vec(),
        sha256: sha256_hex(raw),
        trunk_branch: trunk_branch.to_owned(),
        trunk_remote: trunk_remote.to_owned(),
        forge_kind,
        forge_repository: forge_repository.to_owned(),
        milestone_branches,
        release,
        data,
    })
}

fn parse_milestone_branches(value: &Value, trunk_branch: &str) -> Res<MilestoneBranches> {
    let branches = object(
        value,
        "milestone_branches",
        &["enabled", "branch_format", "pull_request"],
        &[],
    )?;
    let pull_request = object(
        branches.at("pull_request"),
        "milestone_branches.pull_request",
        &["draft", "ready_requires_green_checks"],
        &[
            "merge_method",
            "release_notes",
            "auto_merge",
            "release_workflow",
        ],
    )?;
    let draft_field = "milestone_branches.pull_request.draft";
    if !boolean(pull_request.at("draft"), draft_field)? {
        let problem = "must be true: the Controller only opens Draft pull requests";
        return Err(refuse(problem, draft_field));
    }
    let branch_format = string(
        branches.at("branch_format"),
        "milestone_branches.branch_format",
    )?;
    check_branch_format(branch_format, trunk_branch)?;
    let merge_field = "milestone_branches.pull_request.merge_method";
    let green_field = "milestone_branches.pull_request.ready_requires_green_checks";
    let default = |text: &str| Value::Str(text.to_owned());
    // The order decides which of several wrong fields is named.
    let parsed = MilestoneBranches {
        enabled: boolean(branches.at("enabled"), "milestone_branches.enabled")?,
        branch_format: branch_format.to_owned(),
        draft: true,
        ready_requires_green_checks: boolean(
            pull_request.at("ready_requires_green_checks"),
            green_field,
        )?,
        merge_method: kind(
            pull_request
                .get("merge_method")
                .unwrap_or(&default(MERGE_METHOD_MERGE)),
            merge_field,
            MERGE_METHODS,
        )?,
        release_notes: pull_request
            .get("release_notes")
            .map(release_notes)
            .transpose()?,
        auto_merge: boolean(
            pull_request
                .get("auto_merge")
                .unwrap_or(&Value::Bool(false)),
            "milestone_branches.pull_request.auto_merge",
        )?,
        release_workflow: release_workflow(
            pull_request
                .get("release_workflow")
                .unwrap_or(&default(DEFAULT_RELEASE_WORKFLOW)),
        )?,
    };
    if parsed.auto_merge {
        if parsed.merge_method != MERGE_METHOD_SQUASH {
            let problem = format!(
                "must be {} when auto_merge is true: the squash verification and the release wait \
                 are squash-mode only",
                py_repr_str(MERGE_METHOD_SQUASH)
            );
            return Err(refuse(problem, merge_field));
        }
        if !parsed.ready_requires_green_checks {
            let problem = "must be true when auto_merge is true: the Controller merges only after \
                           it has seen green checks";
            return Err(refuse(problem, green_field));
        }
    }
    Ok(parsed)
}

fn release_workflow(value: &Value) -> Res<String> {
    let field = "milestone_branches.pull_request.release_workflow";
    let name = string(value, field)?;
    if name.contains('/') || matches!(name, "." | "..") {
        let problem = format!(
            "{} must be a workflow file name under .github/workflows/, without a '/'",
            py_repr_str(name)
        );
        return Err(refuse(problem, field));
    }
    Ok(name.to_owned())
}

fn release_notes(value: &Value) -> Res<ReleaseNotes> {
    let field = "milestone_branches.pull_request.release_notes";
    let section = object(value, field, &["path", "heading"], &[])?;
    let path_field = format!("{field}.path");
    let path = string(section.at("path"), &path_field)?;
    template_placeholders(path, &path_field, RELEASE_NOTES_PATH)?;
    for sample in &SAMPLE_WORK_ITEM_IDS[..2] {
        let rendered = render(path, &[("work_item_id", sample)])?;
        check_relative_path(&rendered, &path_field)?;
    }
    let heading_field = format!("{field}.heading");
    let heading = string(section.at("heading"), &heading_field)?;
    if heading.contains(['\n', '\r']) || py_strip(heading).is_empty() {
        let problem = format!("{} must be a non-empty single line", py_repr_str(heading));
        return Err(refuse(problem, &heading_field));
    }
    Ok(ReleaseNotes {
        path: path.to_owned(),
        heading: heading.to_owned(),
    })
}

const RELEASE_KEYS: &[&str] = &[
    "enabled",
    "trigger",
    "version_scheme",
    "tag_format",
    "build",
    "verify",
    "artifacts",
    "publication",
];

fn parse_release(value: &Value) -> Res<Release> {
    // The trigger decides which keys the section takes, so it is read first. Without one,
    // `object` names the wrong type or the missing key.
    let trigger = value
        .get("trigger")
        .map(|trigger| kind(trigger, "release.trigger", RELEASE_TRIGGERS))
        .transpose()?;
    let by_commits = trigger.as_deref() == Some(TRIGGER_CONVENTIONAL_COMMIT);
    let trigger_shown = py_repr_str(TRIGGER_CONVENTIONAL_COMMIT);
    if by_commits && value.get("version_source").is_some() {
        let problem = format!(
            "is not admitted under the {trigger_shown} trigger: the release tags are the version"
        );
        return Err(refuse(problem, "release.version_source"));
    }
    let (own, optional): (&str, &[&str]) = if by_commits {
        ("change_types", &["abandoned_tags", "bump_overrides"])
    } else {
        ("version_source", &["abandoned_tags"])
    };
    let section = object(value, "release", &[RELEASE_KEYS, &[own]].concat(), optional)?;
    let enabled = boolean(section.at("enabled"), "release.enabled")?;
    let version_scheme = kind(
        section.at("version_scheme"),
        "release.version_scheme",
        VERSION_SCHEMES,
    )?;

    let (mut version_source_kind, mut version_source_path) = (None, None);
    let (mut change_types, mut bump_overrides) = (Table::new(), Table::new());
    if by_commits {
        // Python also refuses a scheme other than `semver` here, the only one there is.
        change_types = bump_table(
            section.at("change_types"),
            "release.change_types",
            (is_commit_type, "a lowercase type"),
            conventional_commit::CHANGE_TYPE_BUMPS,
            true,
        )?;
        if let Some(overrides) = section.get("bump_overrides") {
            bump_overrides = bump_table(
                overrides,
                "release.bump_overrides",
                (is_commit, "a 40-hex commit"),
                conventional_commit::BUMPS,
                false,
            )?;
        }
    } else {
        let source = object(
            section.at("version_source"),
            "release.version_source",
            &["kind", "path"],
            &[],
        )?;
        version_source_kind = Some(kind(
            source.at("kind"),
            "release.version_source.kind",
            VERSION_SOURCES,
        )?);
        let path_field = "release.version_source.path";
        let path = string(source.at("path"), path_field)?;
        check_relative_path(path, path_field)?;
        version_source_path = Some(path.to_owned());
    }

    let tag_format = string(section.at("tag_format"), "release.tag_format")?;
    check_tag_format(tag_format)?;

    let build = command(section.at("build"), "release.build", BUILD)?;
    let verify = command(section.at("verify"), "release.verify", VERIFY)?;
    let (artifact_paths, checksums) = parse_artifacts(section.at("artifacts"))?;

    let publication = object(
        section.at("publication"),
        "release.publication",
        &["kind", "title", "notes"],
        &[],
    )?;
    let publication_kind = kind(
        publication.at("kind"),
        "release.publication.kind",
        PUBLICATION_KINDS,
    )?;
    let (title_field, notes_field) = ("release.publication.title", "release.publication.notes");
    let title = string(publication.at("title"), title_field)?;
    let notes = string(publication.at("notes"), notes_field)?;
    template_placeholders(title, title_field, PUBLICATION)?;
    template_placeholders(notes, notes_field, PUBLICATION_NOTES)?;

    let abandoned_tags = match section.get("abandoned_tags") {
        None => Vec::new(),
        Some(tags) => parse_abandoned_tags(tags, tag_format, &version_scheme)?,
    };
    Ok(Release {
        enabled,
        trigger: trigger.expect("a required key"),
        version_source_kind,
        version_source_path,
        version_scheme,
        tag_format: tag_format.to_owned(),
        abandoned_tags,
        build,
        verify,
        artifact_paths,
        checksums,
        publication_kind,
        publication_title: title.to_owned(),
        publication_notes: notes.to_owned(),
        change_types,
        bump_overrides,
    })
}

fn parse_artifacts(value: &Value) -> Res<(Vec<String>, String)> {
    let artifacts = object(value, "release.artifacts", &["paths", "checksums"], &[])?;
    let paths = string_list(artifacts.at("paths"), "release.artifacts.paths")?;
    for (index, path) in paths.iter().enumerate() {
        let field = format!("release.artifacts.paths[{index}]");
        template_placeholders(path, &field, ARTIFACTS)?;
        let rendered = render(path, &[("version", SAMPLE_VERSIONS[1])])?;
        check_relative_path(&rendered, &field)?;
    }
    if has_duplicates(&paths) {
        let problem = "lists a path more than once";
        return Err(refuse(problem, "release.artifacts.paths"));
    }
    let field = "release.artifacts.checksums";
    let checksums = string(artifacts.at("checksums"), field)?;
    let shown = py_repr_str(checksums);
    if checksums.contains(['/', '{', '}']) || matches!(checksums, "." | "..") {
        return Err(refuse(format!("{shown} must be a plain file name"), field));
    }
    // The template's own file name: one that only renders to `checksums` is not seen.
    let name = |path: &String| path.rsplit('/').next() == Some(checksums);
    if paths.iter().any(name) {
        let problem = format!("{shown} collides with an artifact's file name");
        return Err(refuse(problem, field));
    }
    Ok((paths, checksums.to_owned()))
}

fn parse_abandoned_tags(value: &Value, tag_format: &str, scheme: &str) -> Res<Vec<String>> {
    let field = "release.abandoned_tags";
    let Value::List(items) = value else {
        let problem = format!("must be a list of tags, not {}", value.py_repr()?);
        return Err(refuse(problem, field));
    };
    let mut tags = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let field = format!("{field}[{index}]");
        let tag = string(item, &field)?;
        if version_of_tag(tag_format, tag).is_none() {
            let problem = format!(
                "{} does not render from tag_format {} with a {scheme} version",
                py_repr_str(tag),
                py_repr_str(tag_format)
            );
            return Err(refuse(problem, &field));
        }
        tags.push(tag.to_owned());
    }
    if has_duplicates(&tags) {
        return Err(refuse("lists a tag more than once", field));
    }
    Ok(tags)
}

/// An object from keys that pass the check to one of `values`. `key` is the check and its name.
fn bump_table(
    value: &Value,
    field: &str,
    key: (fn(&str) -> bool, &str),
    values: &[&str],
    required: bool,
) -> Res<Table> {
    let Value::Dict(items) = value else {
        let problem = format!("must be a JSON object, not {}", value.py_repr()?);
        return Err(refuse(problem, field));
    };
    if required && items.is_empty() {
        return Err(refuse("must name at least one entry", field));
    }
    let (is_key, key_name) = key;
    let mut table = Table::new();
    for (key, bump) in items {
        if !is_key(key) {
            let problem = format!("{} is not {key_name}", py_repr_str(key));
            return Err(refuse(problem, field));
        }
        match bump {
            Value::Str(bump) if values.contains(&bump.as_str()) => {
                table.push((key.clone(), bump.clone()));
            }
            _ => {
                let problem = format!("{} is not one of {}", bump.py_repr()?, listed(values));
                return Err(refuse(problem, &format!("{field}.{key}")));
            }
        }
    }
    Ok(table)
}

// ---------------------------------------------------------------------------
// Reading from a committed tree.
// ---------------------------------------------------------------------------

fn git(repo_root: &Path, args: &[&str]) -> Res<GitOutput> {
    let mut argv: Vec<OsString> = vec!["-C".into(), py_normalize(repo_root).into()];
    argv.extend(args.iter().map(OsString::from));
    call_git(argv, false)
}

/// The bytes of `path` in the tree of `rev`, or `None` when the tree has no such entry. The blob
/// is read by the id that `ls-tree` listed, so a `rev` that moves in between does not matter. Any
/// other outcome refuses: a read that cannot be decided is never "absent".
fn read_blob(repo_root: &Path, rev: &str, path: &str) -> Res<Option<Vec<u8>>> {
    let at_rev = || ("rev", Value::Str(rev.to_owned()));
    let failed = |what: String, result: &GitOutput| {
        refuse_with(
            format!("{what} at {rev}: {}", stripped(&result.stderr)),
            None,
            vec![at_rev(), ("git_exit", Value::int(result.status.into()))],
        )
    };
    let listing = git(repo_root, &["ls-tree", "-z", rev, "--", path])?;
    if listing.status != 0 {
        return Err(failed(format!("cannot list {path}"), &listing));
    }
    if listing.stdout.is_empty() {
        return Ok(None);
    }
    let entries: Vec<&[u8]> = listing
        .stdout
        .split(|byte| *byte == 0)
        .filter(|entry| !entry.is_empty())
        .collect();
    let Some(entry) = entries.first() else {
        return Err(WorkflowError::builtin("IndexError", "list index out of range").into());
    };
    let tab = entry.iter().position(|byte| *byte == b'\t');
    let (meta, name) = tab.map_or((*entry, &b""[..]), |at| (&entry[..at], &entry[at + 1..]));
    // `bytes.split()`: ASCII whitespace, vertical tab included.
    let fields: Vec<&[u8]> = meta
        .split(|byte| matches!(byte, b' ' | b'\t'..=b'\r'))
        .filter(|field| !field.is_empty())
        .collect();
    let unexpected = || {
        let problem = format!(
            "git ls-tree returned an unexpected listing for {path} at {rev}: {}",
            py_repr_bytes(&listing.stdout)
        );
        refuse_with(problem, None, vec![at_rev()])
    };
    let &[mode, kind, oid] = fields.as_slice() else {
        return Err(unexpected());
    };
    if entries.len() != 1 || String::from_utf8_lossy(name) != path {
        return Err(unexpected());
    }
    // `bytes.decode("ascii", "replace")`.
    let ascii = |field: &[u8]| -> String {
        let shown = |byte: &u8| match byte.is_ascii() {
            true => char::from(*byte),
            false => char::REPLACEMENT_CHARACTER,
        };
        field.iter().map(shown).collect()
    };
    let (mode, kind, oid) = (ascii(mode), ascii(kind), ascii(oid));
    if kind != "blob" || !matches!(mode.as_str(), "100644" | "100755") {
        let problem = format!("{path} at {rev} is a {kind} with mode {mode}, not a regular file");
        return Err(refuse_with(problem, None, vec![at_rev()]));
    }
    let blob = git(repo_root, &["cat-file", "blob", &oid])?;
    if blob.status != 0 {
        return Err(failed(format!("cannot read {path} ({oid})"), &blob));
    }
    Ok(Some(blob.stdout))
}

/// The policy committed at `rev` (Python's default: `HEAD`), or `None` when its tree has none.
pub fn read_committed_policy(repo_root: &Path, rev: &str) -> Res<Option<RepositoryPolicy>> {
    parse_committed_policy(read_committed_policy_bytes(repo_root, rev)?.as_deref(), rev)
}

/// The bytes of [`POLICY_PATH`] committed at `rev`, or `None` when its tree has none.
pub fn read_committed_policy_bytes(repo_root: &Path, rev: &str) -> Res<Option<Vec<u8>>> {
    read_blob(repo_root, rev, POLICY_PATH)
}

/// [`parse_policy`] of the bytes read at `rev`, which a refusal then names.
pub fn parse_committed_policy(raw: Option<&[u8]>, rev: &str) -> Res<Option<RepositoryPolicy>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    parse_policy(raw).map(Some).map_err(|error| match error {
        PolicyError::Refused(mut refusal) => {
            let rev = Value::Str(rev.to_owned());
            refusal.evidence.push(("rev".to_owned(), rev));
            refusal.into()
        }
        other => other,
    })
}

/// The version that the policy's version source declares at `rev`, read from the committed tree.
pub fn read_committed_version(
    repo_root: &Path,
    policy: &RepositoryPolicy,
    rev: &str,
) -> Res<String> {
    let release = &policy.release;
    let refuse = |problem: String, field: &str| {
        refuse_with(
            problem,
            Some(field),
            vec![("rev", Value::Str(rev.to_owned()))],
        )
    };
    let Some(path) = &release.version_source_path else {
        return Err(refuse(
            no_version_source(&release.trigger),
            "release.trigger",
        ));
    };
    let Some(raw) = read_blob(repo_root, rev, path)? else {
        return Err(refuse(
            format!("the version source {path} does not exist at {rev}"),
            "release.version_source.path",
        ));
    };
    let unreadable = |reason: &str| {
        refuse(
            format!("cannot read the version at {rev}: {reason}"),
            "release.version_source",
        )
    };
    let text = decode_utf8_strict(&raw).map_err(|error| unreadable(&error.to_string()))?;
    release.read_version(&text).map_err(|error| {
        if error.class() == "ValueError" {
            unreadable(error.message())
        } else {
            error.into()
        }
    })
}
