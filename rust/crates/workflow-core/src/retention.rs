//! The read-only retention report from the frozen workflow_retention.py.

mod apply;
mod apply_text;
mod cli;
pub use apply_text::{render_archive_text, render_prune_text, render_remove_text};

use apply::archive::{index_of, owner, repository_of, Owner};
pub(crate) use apply::with_probe;
pub use apply::{archive_item, prune_archives, remove_item, ApplyOptions};
pub(crate) mod walk;

pub use cli::{
    render_text, report_command, retention_command, retention_command_with_prog, size,
    CommandOutput,
};
pub use walk::{open_review_root, ReadErrors};

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};

use crate::fingerprint::BundleKey;
use crate::forge::{self, Forge, GhRunner, Resolve};
use crate::git::{self, Captured, CwdRepr, GitEnv, GitError, GitRunner, SubprocessCall};
use crate::pyfmt::os::{oserror_text, path_text, py_normalize};
use crate::pyfmt::{decode_text_mode, py_repr_str, py_strip, py_truthy, py_type_name};
use crate::wferr::Error;

const STATE_PATH: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const COMPLETE: &str = "MILESTONE_COMPLETE";
const ARCHIVE_SUFFIX: &str = ".tar.zst";
const KEEP_RECENT: usize = 3;
pub const DEFAULT_TTL_DAYS: i64 = 30;
pub const DEFAULT_ARCHIVE_ROOT: &str = "~/.local/share/workflow-archive";

/// Python's coded refusal. Its exception text is the message alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetentionError {
    pub code: String,
    pub message: String,
    pub next_step: String,
}

impl RetentionError {
    pub fn new(
        code: impl Into<String>,
        message: impl Into<String>,
        next_step: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            next_step: next_step.into(),
        }
    }
}

impl fmt::Display for RetentionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RetentionError {}

#[derive(Debug)]
pub enum ReportError {
    Refused(RetentionError),
    Python(Error),
}

impl From<RetentionError> for ReportError {
    fn from(error: RetentionError) -> Self {
        Self::Refused(error)
    }
}

impl From<Error> for ReportError {
    fn from(error: Error) -> Self {
        Self::Python(error)
    }
}

pub fn load_state(repo_root: &Path) -> Result<Value, ReportError> {
    let path = repo_root.join(STATE_PATH);
    if path.as_os_str().as_bytes().contains(&0) {
        return Err(Error::builtin("ValueError", "embedded null byte").into());
    }
    let bytes = fs::read(&path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            RetentionError::new(
                "state_missing",
                format!("{STATE_PATH} does not exist in {}", path_text(repo_root)),
                "run it in a Workflow repository, or pass --repo-root",
            )
        } else {
            RetentionError::new(
                "state_invalid",
                format!(
                    "{STATE_PATH} cannot be read: {}",
                    oserror_text(&error, Some(&path), None)
                ),
                "repair the state file",
            )
        }
    })?;
    let text = decode_text_mode(&bytes).map_err(|error| {
        RetentionError::new(
            "state_invalid",
            format!("{STATE_PATH} is not valid UTF-8 (byte {})", error.start),
            "repair the state file",
        )
    })?;
    let state = crate::pyjson::read(&text, true).map_err(|error| -> ReportError {
        let error = crate::json::JsonError::from(error);
        if error.domain_refusal().is_some() {
            Error::from(crate::errors::WorkflowError::from_json_error(&error)).into()
        } else {
            let message = match error {
                crate::json::JsonError::Syntax(message) => message,
                other => other.to_string(),
            };
            RetentionError::new(
                "state_invalid",
                format!("{STATE_PATH} is not JSON: {message}"),
                "repair the state file",
            )
            .into()
        }
    })?;
    if !state["work_items"].is_object() {
        return Err(RetentionError::new(
            "state_invalid",
            format!("{STATE_PATH} has no work_items object"),
            "repair the state file",
        )
        .into());
    }
    Ok(state)
}

fn without_final_newline(text: &str) -> &str {
    text.strip_suffix('\n').unwrap_or(text)
}

pub fn anchor(item: &Value) -> Option<&str> {
    let approval = &item["technical_approval"];
    let commit = if py_truthy(&approval["reviewed_content_commit"])
        && py_truthy(&approval["approved_review_content_id"])
    {
        &approval["reviewed_content_commit"]
    } else {
        &item["reviewed_implementation_head"]
    };
    commit.as_str().filter(|text| {
        let text = without_final_newline(text);
        text.len() == 40
            && text
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

pub fn tracked_counts(
    git: &dyn GitRunner,
    repo_root: &Path,
) -> Result<BTreeMap<String, usize>, ReportError> {
    let done = git::subprocess_run(
        git,
        &SubprocessCall {
            argv: ["git", "ls-files", "-z", "--", ".ai-review"]
                .map(str::to_owned)
                .into(),
            cwd: Some((repo_root.into(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: None,
            text: false,
            check: false,
            timeout: None,
        },
    )
    .map_err(|error| match error {
        GitError::Spawn(_) => RetentionError::new(
            "repository_unknown",
            format!("git could not run: {error}"),
            "install Git",
        )
        .into(),
        other => ReportError::Python(Error::Git(other)),
    })?;
    let (Captured::Bytes(stdout), Captured::Bytes(stderr)) = (done.stdout, done.stderr) else {
        unreachable!("byte mode")
    };
    if done.returncode != 0 {
        return Err(RetentionError::new(
            "repository_unknown",
            format!(
                "git ls-files failed: {}",
                py_strip(&String::from_utf8_lossy(&stderr))
            ),
            "run it inside a Git repository, or pass --repo-root",
        )
        .into());
    }
    let listing = std::str::from_utf8(&stdout).map_err(|_| {
        RetentionError::new("repository_unknown",
        "git ls-files printed a path under .ai-review that is not valid UTF-8",
        "rename or untrack that path (git ls-files -z -- .ai-review lists them), then run it again")
    })?;
    let mut counts = BTreeMap::new();
    for path in listing.split('\0') {
        if let Some((".ai-review", remainder)) = path.split_once('/') {
            if let Some((id, _)) = remainder.split_once('/') {
                *counts.entry(id.to_owned()).or_default() += 1;
            }
        }
    }
    Ok(counts)
}

pub struct ReportOptions<'a> {
    pub archive_root: &'a Path,
    pub ttl_days: i64,
    /// UTC Unix timestamp in microseconds.
    pub now: i64,
    pub review_root: Option<&'a fs::File>,
}

pub struct ReportContext<'a> {
    pub forge: Forge<'a>,
    pub run: &'a dyn GhRunner,
    pub resolve: Option<Resolve<'a>>,
    pub platform_ok: bool,
}

pub const fn platform_ok() -> bool {
    cfg!(all(target_os = "linux", target_arch = "x86_64"))
}

pub fn iso(moment: i64) -> String {
    format!(
        "{:0>20}",
        crate::clock::format_utc_stamp(moment.div_euclid(1_000_000))
    )
}

fn valid_id(id: &str) -> bool {
    let text = without_final_newline(id);
    !matches!(id, "runtime" | "archive")
        && text.len() <= 64
        && text
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

pub fn query(context: &ReportContext<'_>, root: &Path, commit: &str) -> Result<Value, Error> {
    match forge::query_forge_pr_facts(
        &context.forge,
        root,
        &json!(commit),
        context.run,
        context.resolve,
    ) {
        Ok(mut result) => Ok(result["facts"].take()),
        Err(error) if error.is_parity_domain_refusal() => Err(error),
        Err(error) => {
            let code = match error.class_name() {
                "ForgeUnavailableError" => "forge_unavailable",
                "ForgeUndecidableError" => "forge_undecidable",
                "ForgeProvenanceRequiredError" => "forge_provenance_required",
                "ForgeDigestMismatchError" => "forge_digest_mismatch",
                "ForgeRepositoryMismatchError" => "forge_repository_mismatch",
                "ForgeUnparseableError" => "forge_unparseable",
                _ if forge::is_forge_error(&error) => "forge_error",
                _ => "unexpected",
            };
            Ok(json!(format!("query_failed:{code}")))
        }
    }
}

fn rejected(id: &str, item: &Value, reason: &str) -> Value {
    json!({"work_item_id": id, "phase": item["phase"].as_str(), "reason": reason})
}

fn phase(items: &Map<String, Value>, key: &str) -> bool {
    items
        .get(key)
        .is_some_and(|entry| entry["phase"] == COMPLETE)
}

fn classify(
    context: &ReportContext<'_>,
    repo_root: &Path,
    items: &Map<String, Value>,
) -> Result<(Vec<Merged>, Vec<Value>), Error> {
    let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
    for (key, entry) in items {
        if let Some(parent) = entry["parent_work_item_id"].as_str() {
            children.entry(parent).or_default().push(key);
        }
    }
    let mut not_finished = Vec::new();
    let mut candidates = Vec::new();
    for (id, entry) in items {
        let reason = if !valid_id(id) {
            "invalid_id"
        } else if !entry.is_object() {
            "invalid_entry"
        } else if entry["phase"] != COMPLETE {
            "open_phase"
        } else {
            let parent = &entry["parent_work_item_id"];
            if parent.is_array() || parent.is_object() {
                let kind = py_type_name(parent);
                return Err(Error::builtin(
                    "TypeError",
                    format!("cannot use '{kind}' as a dict key (unhashable type: '{kind}')"),
                ));
            }
            if (!parent.is_null() && !parent.as_str().is_some_and(|key| phase(items, key)))
                || children
                    .get(id.as_str())
                    .is_some_and(|ids| ids.iter().any(|key| !phase(items, key)))
            {
                "family_open"
            } else if let Some(commit) = anchor(entry) {
                candidates.push((
                    entry["last_transition"].as_str().unwrap_or(""),
                    id.as_str(),
                    commit,
                ));
                continue;
            } else {
                "no_anchor"
            }
        };
        not_finished.push(rejected(id, entry, reason));
    }
    candidates.sort_by(|a, b| b.0.cmp(a.0).then_with(|| a.1.cmp(b.1)));
    let mut merged = Vec::new();
    for (last, id, commit) in candidates {
        let facts = query(context, repo_root, commit)?;
        if let Some(reason) = facts.as_str() {
            not_finished.push(rejected(id, &items[id], reason));
        } else {
            match facts["state"].as_str() {
                Some("merged") => merged.push(Merged {
                    last: last.into(),
                    id: id.into(),
                    facts,
                }),
                Some("none") => not_finished.push(rejected(id, &items[id], "no_pull_request")),
                _ => not_finished.push(rejected(
                    id,
                    &items[id],
                    &format!(
                        "pr_not_merged:{}",
                        crate::pyfmt::py_str_value(&facts["state"])
                    ),
                )),
            }
        }
    }
    not_finished.sort_by(|a, b| a["work_item_id"].as_str().cmp(&b["work_item_id"].as_str()));
    Ok((merged, not_finished))
}

struct Merged {
    last: String,
    id: String,
    facts: Value,
}

fn named_home(user: &str) -> Option<PathBuf> {
    let passwd = fs::read("/etc/passwd").ok()?;
    passwd.split(|&byte| byte == b'\n').find_map(|line| {
        let fields: Vec<_> = line.split(|&byte| byte == b':').collect();
        let [name, _, _, _, _, home, _] = fields.as_slice() else {
            return None;
        };
        (*name == user.as_bytes()).then(|| std::ffi::OsString::from_vec(home.to_vec()).into())
    })
}

fn expanduser(path: &Path, context: &ReportContext<'_>) -> Result<PathBuf, Error> {
    let raw = path.as_os_str().as_bytes();
    let end = raw
        .iter()
        .position(|&byte| byte == b'/')
        .unwrap_or(raw.len());
    let Some(user) = raw[..end].strip_prefix(b"~") else {
        return Ok(path.to_owned());
    };
    let home = if user.is_empty() {
        context
            .forge
            .environ
            .get("HOME")
            .map(PathBuf::from)
            .or_else(std::env::home_dir)
    } else {
        std::str::from_utf8(user).ok().and_then(named_home)
    };
    home.map(|home| {
        let mut bytes = home.into_os_string().into_vec();
        bytes.truncate(
            bytes
                .iter()
                .rposition(|&byte| byte != b'/')
                .map_or(0, |i| i + 1),
        );
        bytes.extend_from_slice(&raw[end..]);
        if bytes.is_empty() {
            bytes.push(b'/');
        }
        PathBuf::from(OsString::from_vec(bytes))
    })
    .ok_or_else(|| Error::builtin("RuntimeError", "Could not determine home directory."))
}

/// OWNER/NAME of the `origin` remote.
fn origin(context: &ReportContext<'_>, repo_root: &Path) -> Result<String, ReportError> {
    forge::origin_repository(&context.forge, repo_root).map_err(|error| {
        if forge::is_forge_error(&error) {
            RetentionError::new(
                "repository_unknown",
                error.message(),
                "add a github.com `origin` remote, or pass --repo-root",
            )
            .into()
        } else {
            ReportError::Python(error)
        }
    })
}

pub fn build_report(
    context: &ReportContext<'_>,
    repo_root: &Path,
    options: &ReportOptions<'_>,
) -> Result<Value, ReportError> {
    if !context.platform_ok {
        return Err(RetentionError::new(
            "path_unsafe",
            "this platform has no descriptor-relative file access",
            "run it on Linux or macOS",
        )
        .into());
    }
    let repo_root = py_normalize(repo_root);
    let state = load_state(&repo_root)?;
    let repository = origin(context, &repo_root)?;
    let (_, repo_name) = repository.split_once('/').expect("validated repository");
    if matches!(repo_name, "." | "..") {
        return Err(RetentionError::new(
            "repository_unknown",
            format!(
                "the repository name {} cannot name a directory",
                py_repr_str(repo_name)
            ),
            "fix the `origin` remote, or pass --repo-root",
        )
        .into());
    }
    let archive_root = py_normalize(options.archive_root);
    let archive_dir = py_normalize(&expanduser(&archive_root, context)?.join(repo_name));
    let (merged, not_finished) = classify(
        context,
        &repo_root,
        state["work_items"]
            .as_object()
            .expect("validated work_items"),
    )?;
    let tracked = tracked_counts(context.forge.git, &repo_root)?;
    let mut errors = ReadErrors::new();
    let own_fd = if options.review_root.is_none() {
        open_review_root(&repo_root, &mut errors)
    } else {
        None
    };
    Assembly {
        repo_root: &repo_root,
        archive_dir: &archive_dir,
        options,
        ai_fd: options.review_root.or(own_fd.as_ref()),
        tracked: &tracked,
        errors,
    }
    .assemble(&repository, merged, not_finished)
}

fn absent_archive(readable: bool) -> Value {
    json!({"present": false, "readable": readable, "bytes": null, "modified": null, "age_days": null, "prunable": false})
}

fn modified_micros(info: &fs::Metadata) -> Option<i64> {
    let timestamp = info.mtime() as f64 + info.mtime_nsec() as f64 * 1e-9;
    let seconds = timestamp.floor();
    (seconds as i64)
        .checked_mul(1_000_000)?
        .checked_add(((timestamp - seconds) * 1e6).round_ties_even() as i64)
}

// Correctly rounded integer-ratio conversion, matching Python's true division.
fn microseconds_to_seconds(micros: u128) -> f64 {
    if micros == 0 {
        return 0.0;
    }
    let mut exponent = (127 - micros.leading_zeros()) as i32 - 20;
    if exponent >= 0 {
        if micros < (1_000_000_u128 << exponent) {
            exponent -= 1;
        }
    } else if (micros << -exponent) < 1_000_000 {
        exponent -= 1;
    }
    let shift = (52 - exponent) as u32;
    let numerator = micros << shift;
    let mut significand = numerator / 1_000_000;
    let remainder = numerator % 1_000_000;
    if remainder > 500_000 || (remainder == 500_000 && significand % 2 == 1) {
        significand += 1;
    }
    (significand as f64) * 2_f64.powi(exponent - 52)
}

pub fn archive_fact(
    path: &Path,
    now: i64,
    ttl_days: i64,
    errors: &mut ReadErrors,
) -> Result<Value, Error> {
    archive_fact_with_timestamp(path, now, ttl_days, errors, None)
}

#[doc(hidden)]
pub fn archive_fact_with_timestamp(
    path: &Path,
    now: i64,
    ttl_days: i64,
    errors: &mut ReadErrors,
    timestamp_override: Option<f64>,
) -> Result<Value, Error> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => {
            let timestamp = timestamp_override
                .unwrap_or_else(|| info.mtime() as f64 + info.mtime_nsec() as f64 * 1e-9);
            let seconds = timestamp.floor();
            if seconds >= 9_223_372_036_854_775_808.0 || seconds < -9_223_372_036_854_775_808.0 {
                return Err(Error::builtin(
                    "OverflowError",
                    "timestamp out of range for platform time_t",
                ));
            }
            let second = seconds as i64;
            let stamp = crate::clock::format_utc_stamp(second);
            let year: i64 = stamp
                .rsplit_once('-')
                .and_then(|(p, _)| p.rsplit_once('-'))
                .and_then(|(y, _)| y.parse().ok())
                .unwrap_or(0);
            if year - 1900 < i64::from(i32::MIN) || year - 1900 > i64::from(i32::MAX) {
                return Err(Error::builtin(
                    "OSError",
                    "[Errno 75] Value too large for defined data type",
                ));
            }
            if !(-62_135_596_800..253_402_300_800).contains(&second) {
                let stamp = crate::clock::format_utc_stamp(second);
                let year = stamp
                    .rsplit_once('-')
                    .and_then(|(p, _)| p.rsplit_once('-'))
                    .map(|(y, _)| y)
                    .unwrap_or("0");
                return Err(Error::builtin(
                    "ValueError",
                    format!("year must be in 1..9999, not {year}"),
                ));
            }
            let modified = second
                .checked_mul(1_000_000)
                .and_then(|v| v.checked_add(((timestamp - seconds) * 1e6).round_ties_even() as i64))
                .ok_or_else(|| {
                    Error::builtin(
                        "OverflowError",
                        "timestamp out of range for platform time_t",
                    )
                })?;
            let elapsed = (i128::from(now) - i128::from(modified)).max(0);
            // Python converts timedelta's integer microsecond ratio directly to float.
            let seconds = microseconds_to_seconds(elapsed as u128);
            let remainder = seconds % 86_400.0;
            let quotient = (seconds - remainder) / 86_400.0;
            let floor = quotient.floor();
            let age = (floor + f64::from(quotient - floor > 0.5)) as i128;
            Ok(
                json!({"present": true, "readable": true, "bytes": info.size(), "modified": iso(modified), "age_days": age, "prunable": age > i128::from(ttl_days)}),
            )
        }
        Ok(_) => Ok(absent_archive(true)),
        Err(error) if walk::absent(&error) => Ok(absent_archive(true)),
        Err(error) => {
            walk::unreadable(errors, path, &error);
            Ok(absent_archive(false))
        }
    }
}

struct Assembly<'a> {
    repo_root: &'a Path,
    archive_dir: &'a Path,
    options: &'a ReportOptions<'a>,
    ai_fd: Option<&'a fs::File>,
    tracked: &'a BTreeMap<String, usize>,
    errors: ReadErrors,
}

impl Assembly<'_> {
    fn listing(&mut self, merged: &Merged) -> Value {
        let pr = &merged.facts["pr"];
        let folder = walk::review_folder(
            self.ai_fd,
            self.repo_root,
            &merged.id,
            self.tracked.get(&merged.id).copied().unwrap_or_default(),
            &mut self.errors,
        );
        json!({"work_item_id": merged.id, "last_transition": (!merged.last.is_empty()).then_some(&merged.last),
            "pull_request": {"number": pr["number"], "url": pr["url"]}, "review_folder": folder})
    }

    fn assemble(
        mut self,
        repository: &str,
        merged: Vec<Merged>,
        not_finished: Vec<Value>,
    ) -> Result<Value, ReportError> {
        let linked = fs::symlink_metadata(self.archive_dir).is_ok_and(|info| info.is_symlink());
        if linked {
            walk::note(&mut self.errors, self.archive_dir, "symlink: not followed");
        }
        let index = if linked {
            Ok(Default::default())
        } else {
            index_of(self.archive_dir)
        };
        // The class of an archive that the index does not show to be this repository's.
        let elsewhere = |id: &str, us: Option<&str>| match owner(&index, id, us) {
            Owner::Ours => None,
            Owner::Foreign(_) => Some("foreign"),
            Owner::Unproven(_) => Some("unproven"),
        };
        let mut kept_recent = Vec::new();
        let mut finished = Vec::new();
        for (index, item) in merged.iter().enumerate() {
            let mut record = self.listing(item);
            if index < KEEP_RECENT {
                kept_recent.push(record);
            } else {
                record["archive"] = if linked {
                    absent_archive(true)
                } else {
                    archive_fact(
                        &self
                            .archive_dir
                            .join(format!("{}{ARCHIVE_SUFFIX}", item.id)),
                        self.options.now,
                        self.options.ttl_days,
                        &mut self.errors,
                    )?
                };
                let us = repository_of(&record["pull_request"]["url"]);
                if record["archive"]["present"] == true && elsewhere(&item.id, us).is_some() {
                    record["archive"] = absent_archive(false);
                }
                finished.push(record);
            }
        }
        let classes: HashMap<&str, &str> = [
            (&finished, "finished"),
            (&kept_recent, "recent"),
            (&not_finished, "open"),
        ]
        .into_iter()
        .flat_map(|(records, class)| {
            records
                .iter()
                .filter_map(move |record| record["work_item_id"].as_str().map(|id| (id, class)))
        })
        .collect();
        let pulls: HashMap<&str, Option<&str>> = finished
            .iter()
            .filter_map(|record| {
                let us = repository_of(&record["pull_request"]["url"]);
                record["work_item_id"].as_str().map(|id| (id, us))
            })
            .collect();
        let mut archives = Vec::new();
        let mut keyed = Vec::new();
        let mut removing = Vec::new();
        if !linked {
            for name in walk::archive_names(self.archive_dir, &mut self.errors) {
                if name.as_bytes().len() <= ARCHIVE_SUFFIX.len()
                    || !name.as_bytes().ends_with(ARCHIVE_SUFFIX.as_bytes())
                {
                    continue;
                }
                let mut fact = archive_fact(
                    &self.archive_dir.join(&name),
                    self.options.now,
                    self.options.ttl_days,
                    &mut self.errors,
                )?;
                if fact["present"] == true {
                    let key = BundleKey::from_os_bytes(name.as_bytes());
                    let name = path_text(Path::new(&name));
                    let stem = name
                        .strip_suffix(ARCHIVE_SUFFIX)
                        .expect("matched archive suffix");
                    let fields = fact.as_object_mut().expect("archive fact");
                    fields.shift_remove("present");
                    fields.shift_remove("readable");
                    fields.insert("name".into(), json!(name));
                    fields.insert("work_item_id".into(), json!(stem));
                    let mut class = classes.get(stem).copied().unwrap_or("other");
                    // No command takes a name that is no work item id, so nobody asks whose it is.
                    if matches!(class, "finished" | "other") && valid_id(stem) {
                        let us = pulls.get(stem).copied().unwrap_or(Some(repository));
                        if let Some(elsewhere) = elsewhere(stem, us) {
                            class = elsewhere;
                            fields.insert("prunable".into(), json!(false));
                        }
                    }
                    fields.insert("item".into(), json!(class));
                    keyed.push((key, fact));
                }
            }
            // Python sorts the archive names as `str`, by code point.
            keyed.sort_by(|a, b| a.0.cmp(&b.0));
            archives = keyed.into_iter().map(|(_, fact)| fact).collect();
            removing = walk::removing_ids(self.archive_dir, &mut self.errors);
        }
        let bytes: u128 = finished
            .iter()
            .map(|entry| {
                entry["review_folder"]["bytes"]
                    .as_number()
                    .and_then(serde_json::Number::as_u128)
                    .unwrap_or_default()
            })
            .sum();
        let prunable = archives.iter().filter(|a| a["prunable"] == true).count();
        let complete = self.errors.is_empty();
        let read_errors: Vec<_> = self
            .errors
            .into_iter()
            .map(|(_, (path, error))| json!({"path": path, "error": error}))
            .collect();
        let mut report = json!({
            "schema_version": 1, "kind": "retention-report", "generated_at": iso(self.options.now),
            "repository": repository, "archive_dir": path_text(self.archive_dir), "ttl_days": self.options.ttl_days,
            "keep_recent": KEEP_RECENT, "finished": finished, "kept_recent": kept_recent,
            "not_finished": not_finished, "archives": archives, "removing": removing, "complete": complete,
            "read_errors": read_errors, "totals": {"finished": finished.len(), "finished_folder_bytes": bytes,
                "archives": archives.len(), "prunable": prunable}
        });
        // Not a read error: those stop every cleanup and prune of the Manager.
        if let Err(problem) = index {
            report["index_problem"] = json!(problem);
        }
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_seconds_floor_across_epoch_and_months() {
        assert_eq!(iso(-1), "1969-12-31T23:59:59Z");
        assert_eq!(iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso(1_709_164_800_000_000), "2024-02-29T00:00:00Z");
    }

    #[test]
    fn anchor_keeps_the_approval_precedence() {
        let item = json!({"technical_approval": {"reviewed_content_commit": "bad", "approved_review_content_id": true},
            "reviewed_implementation_head": "a".repeat(40)});
        assert_eq!(anchor(&item), None);
        assert!(
            anchor(&json!({"reviewed_implementation_head": format!("{}\n", "a".repeat(40))}))
                .is_some()
        );
    }

    /// `test_t4_every_query_outcome_and_a_missing_anchor_is_not_finished_with_its_reason`: one
    /// query for each item with an anchor, the newest first. The cases show the reasons.
    #[test]
    fn the_report_queries_each_candidate_once_and_the_newest_first() {
        use crate::forge::{GhLocation, SystemEnviron};
        use crate::git::{FakeGit, GitOutput, Timeout};
        use crate::temp::SystemTempRoot;
        use std::cell::RefCell;

        #[derive(Default)]
        struct Record(RefCell<Vec<String>>);
        impl GhRunner for Record {
            fn run(&self, argv: &[Value], _: Timeout) -> Result<String, Error> {
                let text = Value::from(argv).to_string();
                let commit = text
                    .split(|c: char| !c.is_ascii_hexdigit())
                    .find(|part| part.len() == 40)
                    .expect("a query names its commit");
                self.0.borrow_mut().push(commit.into());
                Err(Error::builtin("RuntimeError", "x"))
            }
        }

        let commit = |digit: &str| digit.repeat(40);
        let item = |last: &str, digit: &str| {
            json!({"phase": COMPLETE, "last_transition": last,
                "reviewed_implementation_head": commit(digit)})
        };
        // neither the order of the names nor that of the file is the order of the dates
        let items = json!({
            "old": item("2026-10-03T00:00:00Z", "3"),
            "new": item("2026-10-09T00:00:00Z", "1"),
            "tie-b": item("2026-10-05T00:00:00Z", "5"),
            "tie-a": item("2026-10-05T00:00:00Z", "4"),
            "anchorless": {"phase": COMPLETE, "last_transition": "2026-10-08T00:00:00Z"},
            "busy": {"phase": "IMPLEMENTING", "reviewed_implementation_head": commit("6")},
            "Bad Id": item("2026-10-08T00:00:00Z", "7"),
        });
        let git = FakeGit::new();
        for _ in 0..4 {
            git.push(Ok(GitOutput {
                status: 0,
                stdout: b"https://github.com/owner/project.git\n".to_vec(),
                stderr: Vec::new(),
            }));
        }
        let run = Record::default();
        let context = ReportContext {
            forge: Forge {
                git: &git,
                temp: &SystemTempRoot,
                environ: &SystemEnviron,
            },
            run: &run,
            resolve: Some(&|_| {
                Ok(GhLocation {
                    path: "/fixture/gh".into(),
                    sha256: "fixture".into(),
                })
            }),
            platform_ok: true,
        };
        let (merged, not_finished) =
            classify(&context, Path::new("/fixture"), items.as_object().unwrap()).unwrap();
        assert!(merged.is_empty());
        let reasons: Vec<_> = not_finished
            .iter()
            .map(|row| (row["work_item_id"].as_str(), row["reason"].as_str()))
            .map(|(id, reason)| (id.unwrap(), reason.unwrap()))
            .collect();
        let failed = "query_failed:unexpected";
        assert_eq!(
            reasons,
            [
                ("Bad Id", "invalid_id"),
                ("anchorless", "no_anchor"),
                ("busy", "open_phase"),
                ("new", failed),
                ("old", failed),
                ("tie-a", failed),
                ("tie-b", failed),
            ]
        );
        assert_eq!(run.0.into_inner(), ["1", "4", "5", "3"].map(commit));
    }

    #[test]
    fn a_query_without_random_bytes_is_an_error_and_no_reason() {
        use crate::entropy::tests::with_no_random;
        use crate::forge::SystemEnviron;
        use crate::git::{FakeGit, GitOutput};
        use crate::temp::SystemTempRoot;

        let git = FakeGit::new();
        for answer in ["https://github.com/owner/project.git\n", ""] {
            git.push(Ok(GitOutput {
                status: 0,
                stdout: answer.into(),
                stderr: Vec::new(),
            }));
        }
        let context = ReportContext {
            forge: Forge {
                git: &git,
                temp: &SystemTempRoot,
                environ: &SystemEnviron,
            },
            run: &crate::forge::DefaultRun,
            resolve: None,
            platform_ok: true,
        };
        let commit = "1".repeat(40);
        let asked = with_no_random(|| query(&context, Path::new("/fixture"), &commit));
        let text = asked.unwrap_err().to_string();
        let begin = "the system gives no random bytes: ";
        assert!(text.starts_with(begin), "{text}");
    }

    #[test]
    fn report_checks_origin_then_reuses_git_for_the_query_and_index() {
        use crate::forge::{GhLocation, SystemEnviron};
        use crate::git::{FakeGit, GitOutput, Timeout};
        use crate::temp::SystemTempRoot;

        struct ForgeOutput;
        impl GhRunner for ForgeOutput {
            fn run(&self, argv: &[Value], timeout: Timeout) -> Result<String, Error> {
                assert_eq!(timeout, Timeout::Int(30));
                Ok(if argv[1] == "pr" {
                    "[]"
                } else {
                    r#"{"isInOrganization":false}"#
                }
                .into())
            }
        }

        let root = crate::testdir::TestDir::new("rt1-git-order");
        let state = root.join(STATE_PATH);
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(
            state,
            json!({"work_items": {"item": {
                "phase": COMPLETE, "reviewed_implementation_head": "a".repeat(40),
            }}})
            .to_string(),
        )
        .unwrap();

        let git = FakeGit::new();
        for stdout in [
            b"https://github.com/owner/project.git\n".as_slice(),
            b"https://github.com/owner/project.git\n",
            b".ai-review/item/file\0",
        ] {
            git.push(Ok(GitOutput {
                status: 0,
                stdout: stdout.into(),
                stderr: Vec::new(),
            }));
        }
        let context = ReportContext {
            forge: Forge {
                git: &git,
                temp: &SystemTempRoot,
                environ: &SystemEnviron,
            },
            run: &ForgeOutput,
            resolve: Some(&|_| {
                Ok(GhLocation {
                    path: "/fixture/gh".into(),
                    sha256: "fixture".into(),
                })
            }),
            platform_ok: true,
        };
        // Fixture controls must be restored even when dispatch exits early with an error.
        let settings = json!({"settings": {"missing_proc": true, "sorted_walk": true}})
            .as_object()
            .unwrap()
            .clone();
        assert!(crate::retention_rt1_ops::dispatch("rt1.iso", &[], &settings).is_err());
        assert!(crate::retention_rt1_ops::dispatch("rt1.iso", &[json!(0)], &settings).is_ok());
        let report = build_report(
            &context,
            &root,
            &ReportOptions {
                archive_root: &root.join("archives"),
                ttl_days: DEFAULT_TTL_DAYS,
                now: 0,
                review_root: None,
            },
        )
        .unwrap();
        assert_eq!(report["not_finished"][0]["reason"], "no_pull_request");
        assert_eq!(report["read_errors"], json!([]));
        let calls = git.calls();
        assert_eq!(calls.len(), 3);
        assert_eq!(calls[0].args, ["remote", "get-url", "origin"]);
        assert_eq!(calls[1].args, calls[0].args);
        assert_eq!(calls[2].args, ["ls-files", "-z", "--", ".ai-review"]);
        assert!(calls.iter().all(|call| call.cwd.as_deref() == Some(&*root)));
    }
}
