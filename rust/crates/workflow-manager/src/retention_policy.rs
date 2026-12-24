//! Port of `workflow_manager/retention_policy.py`: the retention policy and its adoption.
//!
//! The policy file is only a proposal: the mode in force is `off` unless the file is valid and the
//! adoption record is valid and names the file's exact digest. Every failure falls back to `off`.
//! What an unattended run may do is asked of [`PolicyState::unattended`], never of the policy.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use workflow_core::clock::{Clock, SystemClock};
use workflow_core::errors::WorkflowError;
use workflow_core::json::JsonError;
use workflow_core::pyfmt::datetime::{fromisoformat, Parsed};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{self, is_not_found, oserror, strerror, O_NOFOLLOW};
use workflow_core::pyfmt::{py_lower, py_split_ws};
use workflow_core::temp::{last_attempt, py_abspath, SystemTempRoot, TempRoot};
use workflow_pyvalue::value::{
    dict_from_pairs, dumps_with, loads_with_pairs_hook, DumpOptions, HookError, LoadsError, Pairs,
    Value,
};

use crate::pyops::{text, truthy, type_error};
use crate::retention::{shown, PROGRAM};

pub const DIRECTORY: &str = ".workflow-manager";
pub const POLICY_FILE: &str = "retention-policy.json";
pub const RECORD_FILE: &str = "retention-adoption.json";
pub const POLICY_LIMIT: usize = 4096;
pub const RECORD_LIMIT: usize = 16384;
pub const SCHEMA_VERSION: i64 = 1;
pub const MODES: [&str; 4] = ["off", "notify", "cleanup", "both"];
/// Key, maximum and label.
pub const THRESHOLDS: [(&str, i64, &str); 5] = [
    ("finished_items", 100_000, "finished items"),
    ("finished_folder_mib", 1_048_576, "finished folders"),
    ("finished_max_age_days", 3650, "finished age limit"),
    ("archives", 100_000, "archives"),
    ("prunable_archives", 100_000, "prunable archives"),
];
pub const UNATTENDED_BOOLEANS: [&str; 2] = ["cleanup", "prune"];
/// Key, minimum and maximum.
pub const UNATTENDED_INTEGERS: [(&str, i64, i64); 3] = [
    ("keep_recent", 3, 100_000),
    ("ttl_days", 14, 3650),
    ("prune_max_per_run", 1, 100),
];
pub const PROBLEM_LIMIT: usize = 5;
/// Characters of a digest that a sentence and a report show.
pub const DIGEST_SHOWN: usize = 12;
/// The engine's own default archive store.
pub const ARCHIVE_ROOT: &str = "~/.local/share/workflow-archive";

const RECORD_KEYS: [&str; 5] = [
    "schema_version",
    "sha256",
    "adopted_at",
    "confirmation",
    "policy",
];
// The word "unattended" keeps either sentence from matching the other.
const ORDINARY: &str = "adopt the retention policy ";
const UNATTENDED: &str = "adopt the unattended retention policy ";

// x86_64 Linux values, like `O_NOFOLLOW` in workflow-core, which refuses to build elsewhere.
const O_NONBLOCK: i32 = 0o4000;
const O_DIRECTORY: i32 = 0o200000;
const ENOTDIR: i32 = 20;

/// The Python frames left below `_parse` when a command loads a policy: the limit of 1000 less
/// the seven above, as `adopt-retention-policy` and `retention-cleanup` have them.
const FRAMES_LEFT: usize = 993;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Absent,
    FileMissing,
    Invalid,
    NotAdopted,
    RecordInvalid,
    Changed,
    Adopted,
}

impl State {
    pub const ALL: [State; 7] = [
        State::Absent,
        State::FileMissing,
        State::Invalid,
        State::NotAdopted,
        State::RecordInvalid,
        State::Changed,
        State::Adopted,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            State::Absent => "absent",
            State::FileMissing => "file-missing",
            State::Invalid => "invalid",
            State::NotAdopted => "not-adopted",
            State::RecordInvalid => "record-invalid",
            State::Changed => "changed",
            State::Adopted => "adopted",
        }
    }

    /// `WORDS`: what is wrong in this state; none for `Absent` and `Adopted`.
    pub fn words(self) -> Option<&'static str> {
        match self {
            State::Absent | State::Adopted => None,
            State::FileMissing => Some("the adoption record has no policy file"),
            State::Invalid => Some("the policy file is refused"),
            State::NotAdopted => Some("the policy file is valid and not adopted"),
            State::RecordInvalid => Some("the adoption record is refused"),
            State::Changed => Some("the policy file changed since it was adopted"),
        }
    }
}

impl fmt::Display for State {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What [`load`] found. `mode` is the mode in force; `policy` and `digest` are the file's when it
/// is valid, whatever the record says.
#[derive(Clone, Debug, PartialEq)]
pub struct PolicyState {
    pub state: State,
    pub mode: String,
    pub problems: Vec<String>,
    pub policy: Option<Value>,
    pub digest: Option<String>,
    pub adopted_at: Option<String>,
    /// The unattended settings the adoption authorises: only in the `Adopted` state, when the file
    /// has the key and the record's confirmation holds the unattended sentence for its digest.
    pub unattended: Option<Value>,
}

impl PolicyState {
    pub fn new(state: State) -> Self {
        PolicyState {
            state,
            mode: "off".to_owned(),
            problems: Vec::new(),
            policy: None,
            digest: None,
            adopted_at: None,
            unattended: None,
        }
    }

    fn invalid(problems: Vec<String>) -> Self {
        PolicyState {
            problems,
            ..PolicyState::new(State::Invalid)
        }
    }
}

// ---- the schema ----

/// The outer error is the class of an exception Python raises, the inner one a problem it reports.
type Checked<T> = Result<Result<T, String>, &'static str>;

fn no_duplicates(pairs: Pairs) -> Result<Value, String> {
    let mut seen = HashSet::new();
    if let Some((key, _)) = pairs.iter().find(|(key, _)| !seen.insert(key.as_str())) {
        return Err(format!("duplicate key {}", shown(&Value::Str(key.clone()))));
    }
    Ok(dict_from_pairs(pairs))
}

/// The first `NaN`, `Infinity` or `-Infinity` outside a string.
fn first_constant(text: &str) -> Option<(usize, &'static str)> {
    let bytes = text.as_bytes();
    let (mut at, mut quoted) = (0, false);
    while at < bytes.len() {
        match bytes[at] {
            b'\\' if quoted => at += 1,
            b'"' => quoted = !quoted,
            _ if quoted => {}
            _ => {
                let found = ["NaN", "Infinity", "-Infinity"]
                    .into_iter()
                    .find(|name| bytes[at..].starts_with(name.as_bytes()));
                if let Some(name) = found {
                    return Some((at, name));
                }
            }
        }
        at += 1;
    }
    None
}

/// `json.loads` with both hooks. The reader takes no hook for a constant, so what stands before
/// the first one is read alone: Python refuses the constant if that ends where a value is due.
fn loads(text: &str) -> Result<Value, HookError<String>> {
    if let Some((at, name)) = first_constant(text) {
        let before = &text[..at];
        let here = format!("(char {})", before.chars().count());
        if let Err(HookError::Loads(LoadsError::Decode(e))) =
            loads_with_pairs_hook(before, no_duplicates)
        {
            if e.starts_with("Expecting value: ") && e.ends_with(&here) {
                let refused = format!("the constant {name} is not allowed");
                return Err(HookError::Hook(refused));
            }
        }
    }
    loads_with_pairs_hook(text, no_duplicates)
}

/// Whether `_has_surrogate` gets through the value: two frames a container, one for anything else.
fn within_recursion_limit(value: &Value, frames: usize) -> bool {
    match value {
        Value::List(items) => {
            frames >= 2 && items.iter().all(|v| within_recursion_limit(v, frames - 2))
        }
        Value::Dict(items) => {
            let inner = |(_, v): &(String, Value)| within_recursion_limit(v, frames - 2);
            frames >= 2 && (items.is_empty() || frames >= 3) && items.iter().all(inner)
        }
        _ => frames >= 1,
    }
}

/// `_parse`: strict JSON from bytes.
fn parse(data: &[u8]) -> Checked<Value> {
    let Ok(text) = std::str::from_utf8(data) else {
        return Ok(Err("the file is not UTF-8 text".to_owned()));
    };
    let value = match loads(text) {
        Ok(value) => value,
        Err(HookError::Hook(refused)) => {
            return Ok(Err(format!("the file is not accepted: {refused}")))
        }
        Err(HookError::Loads(LoadsError::OutOfDomain(e))) => {
            if e == JsonError::ReadNestingTooDeep.to_string() {
                return Err("RecursionError");
            }
            return Ok(Err("the file holds a lone surrogate".to_owned()));
        }
        Err(HookError::Loads(e)) => {
            return Ok(Err(format!("the file is not valid JSON: {}", e.message())))
        }
    };
    if !within_recursion_limit(&value, FRAMES_LEFT) {
        return Err("RecursionError");
    }
    Ok(Ok(value))
}

/// Whether an `int` that is no `bool` lies in the range; `None` for any other type.
fn int_within(value: &Value, low: i64, high: i64) -> Option<bool> {
    match value {
        Value::Int(n) => Some(n.parse().is_ok_and(|n: i64| (low..=high).contains(&n))),
        _ => None,
    }
}

fn known_mode(mode: Option<&Value>) -> Option<&str> {
    match mode {
        Some(Value::Str(mode)) if MODES.contains(&mode.as_str()) => Some(mode),
        _ => None,
    }
}

/// Every way `policy` breaks the schema; none when it is valid.
pub fn policy_errors(policy: &Value) -> Vec<String> {
    let Value::Dict(items) = policy else {
        return vec![format!("the policy is not an object: {}", shown(policy))];
    };
    let mut errors = Vec::new();
    for (key, _) in items {
        if !["schema_version", "mode", "thresholds", "unattended"].contains(&key.as_str()) {
            errors.push(format!("unknown key {}", shown(&Value::Str(key.clone()))));
        }
    }
    match policy.get("schema_version") {
        None => errors.push("schema_version is missing".to_owned()),
        Some(version) if int_within(version, SCHEMA_VERSION, SCHEMA_VERSION) != Some(true) => {
            errors.push(format!(
                "schema_version must be the integer {SCHEMA_VERSION}, not {}",
                shown(version)
            ));
        }
        Some(_) => {}
    }
    let mode = known_mode(policy.get("mode"));
    match policy.get("mode") {
        None => errors.push("mode is missing".to_owned()),
        Some(given) if mode.is_none() => errors.push(format!(
            "mode must be one of {}, not {}",
            MODES.join(", "),
            shown(given)
        )),
        Some(_) => {}
    }
    let mut count = 0;
    let none = Value::Dict(Vec::new());
    match policy.get("thresholds").unwrap_or(&none) {
        Value::Dict(thresholds) => {
            for (key, value) in thresholds {
                let known = THRESHOLDS.iter().find(|(name, ..)| name == key);
                let Some((_, high, _)) = known else {
                    errors.push(format!(
                        "unknown threshold {}",
                        shown(&Value::Str(key.clone()))
                    ));
                    continue;
                };
                match int_within(value, 1, *high) {
                    None => errors.push(format!(
                        "thresholds.{key} must be an integer, not {}",
                        shown(value)
                    )),
                    Some(false) => errors.push(format!(
                        "thresholds.{key} must be from 1 to {high}, not {}",
                        shown(value)
                    )),
                    Some(true) => count += 1,
                }
            }
            if let Some(mode) = mode.filter(|mode| *mode != "off" && count == 0) {
                errors.push(format!("mode {mode} needs at least one valid threshold"));
            }
        }
        other => errors.push(format!(
            "thresholds must be an object, not {}",
            shown(other)
        )),
    }
    if let Some(unattended) = policy.get("unattended") {
        errors.extend(unattended_errors(unattended, mode));
    }
    errors
}

/// A closed object with all five keys required, and two cross rules.
fn unattended_errors(value: &Value, mode: Option<&str>) -> Vec<String> {
    let Value::Dict(items) = value else {
        return vec![format!(
            "unattended must be an object, not {}",
            shown(value)
        )];
    };
    let mut errors = Vec::new();
    for (key, _) in items {
        let integer = UNATTENDED_INTEGERS.iter().any(|(name, ..)| name == key);
        if !integer && !UNATTENDED_BOOLEANS.contains(&key.as_str()) {
            let key = shown(&Value::Str(key.clone()));
            errors.push(format!("unknown key unattended.{key}"));
        }
    }
    let missing = |key: &str| format!("unattended.{key} is missing");
    for key in UNATTENDED_BOOLEANS {
        match value.get(key) {
            None => errors.push(missing(key)),
            Some(Value::Bool(_)) => {}
            Some(other) => errors.push(format!(
                "unattended.{key} must be true or false, not {}",
                shown(other)
            )),
        }
    }
    for (key, low, high) in UNATTENDED_INTEGERS {
        let Some(given) = value.get(key) else {
            errors.push(missing(key));
            continue;
        };
        match int_within(given, low, high) {
            None => errors.push(format!(
                "unattended.{key} must be an integer, not {}",
                shown(given)
            )),
            Some(false) => errors.push(format!(
                "unattended.{key} must be from {low} to {high}, not {}",
                shown(given)
            )),
            Some(true) => {}
        }
    }
    let off = |key| matches!(value.get(key), Some(Value::Bool(false)));
    if off("cleanup") && off("prune") {
        errors.push("unattended needs cleanup or prune to be true".to_owned());
    }
    if let Some(mode) = mode.filter(|mode| !["cleanup", "both"].contains(mode)) {
        errors.push(format!("unattended needs mode cleanup or both, not {mode}"));
    }
    errors
}

// ---- what is printed about a valid policy ----

/// `str()` of a member; a valid policy has every one this module prints, as a short value.
fn member(object: &Value, key: &str) -> String {
    object.get(key).map_or_else(String::new, |value| {
        text(value).unwrap_or_else(|_| shown(value))
    })
}

fn is_on(object: &Value, key: &str) -> bool {
    object.get(key).is_some_and(truthy)
}

/// The settings of a valid `unattended` object, as one line.
pub fn describe_unattended(unattended: &Value) -> String {
    let word = |key| if is_on(unattended, key) { "on" } else { "off" };
    format!(
        "cleanup {}, prune {}, keep {} recent, ttl {} days, at most {} prunes per run",
        word("cleanup"),
        word("prune"),
        member(unattended, "keep_recent"),
        member(unattended, "ttl_days"),
        member(unattended, "prune_max_per_run")
    )
}

/// What `retention-cleanup --unattended` enforces of a valid `unattended` object.
pub fn enforcement_lines(unattended: &Value) -> Vec<String> {
    if !is_on(unattended, "prune") {
        return vec![
            "  enforced by retention-cleanup --unattended for the cleanup part (archive and \
             remove); unattended.prune is false, so no archive is pruned"
                .to_owned(),
        ];
    }
    vec![
        format!(
            "  enforced by retention-cleanup --unattended: it archives and removes, then prunes \
             archives of finished items whose review folder is already gone, older than \
             {} days, at most {} per run, never one under an interrupted removal",
            member(unattended, "ttl_days"),
            member(unattended, "prune_max_per_run")
        ),
        format!(
            "  deleting an archive cannot be undone; the archive store is {ARCHIVE_ROOT}, \
             which the Manager does not back up"
        ),
    ]
}

/// The unattended lines every output prints; none without a valid file that has the key.
/// `adopting` is true only for the adopt preview, which prints the unattended sentence itself.
pub fn unattended_lines(state: &PolicyState, target: &Path, adopting: bool) -> Vec<String> {
    let policy = state.policy.as_ref();
    let Some(declared) = policy.and_then(|policy| policy.get("unattended")) else {
        return Vec::new();
    };
    let head = if let Some(authorised) = &state.unattended {
        format!(
            "  unattended retention: adopted with the unattended sentence: {}",
            describe_unattended(authorised)
        )
    } else if state.state == State::Adopted {
        let step = if adopting {
            "adopt again with the unattended sentence printed below".to_owned()
        } else {
            format!("run {}", adopt_command(target))
        };
        format!(
            "  unattended retention: the file declares it, but the adoption authorises \
             nothing unattended; only the unattended sentence authorises it: {step}"
        )
    } else {
        format!(
            "  unattended retention: the file declares {}; adopting it with the unattended \
             sentence would authorise that",
            describe_unattended(declared)
        )
    };
    let mut lines = vec![head];
    lines.extend(enforcement_lines(
        state.unattended.as_ref().unwrap_or(declared),
    ));
    lines
}

/// The bytes the digest covers. Fails only for an integer over Python's digit limit.
pub fn canonical(policy: &Value) -> Result<Vec<u8>, WorkflowError> {
    let options = DumpOptions {
        ensure_ascii: false,
        ..DumpOptions::COMPACT_SORTED
    };
    dumps_with(policy, &options).map(String::into_bytes)
}

pub fn digest_of(policy: &Value) -> Result<String, WorkflowError> {
    canonical(policy).map(|bytes| sha256_hex(&bytes))
}

// ---- the confirmation sentence ----

/// `digest[:DIGEST_SHOWN]`
pub fn digest_shown(digest: &str) -> &str {
    let cut = digest.char_indices().nth(DIGEST_SHOWN);
    cut.map_or(digest, |(cut, _)| &digest[..cut])
}

pub fn sentence(digest: &str) -> String {
    format!("Adopt the retention policy {}.", digest_shown(digest))
}

pub fn unattended_sentence(digest: &str) -> String {
    format!(
        "Adopt the unattended retention policy {}.",
        digest_shown(digest)
    )
}

/// The digest prefix of every sentence that starts with `opening`, after collapsing whitespace and
/// folding case: `findall(opening + r"([0-9a-f]{12})\.")`.
fn found(opening: &str, text: &str) -> Vec<String> {
    let folded = py_lower(&py_split_ws(text).join(" "));
    let prefix = |rest: &str| {
        let bytes = rest.as_bytes();
        let hex = bytes.iter().take(DIGEST_SHOWN);
        let hex = hex.filter(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        let ends = bytes.get(DIGEST_SHOWN) == Some(&b'.');
        (ends && hex.count() == DIGEST_SHOWN).then(|| rest[..DIGEST_SHOWN].to_owned())
    };
    folded.split(opening).skip(1).filter_map(prefix).collect()
}

fn found_in(opening: &str, value: &Value) -> Vec<String> {
    match value {
        Value::Str(text) => found(opening, text),
        _ => Vec::new(),
    }
}

/// At least one sentence, and every one names the digest.
fn names(found: &[String], digest: &str) -> bool {
    !found.is_empty() && found.iter().all(|prefix| prefix == digest_shown(digest))
}

/// Whether `text` names `digest` with the ordinary sentence. Every sentence of that kind must.
pub fn confirmation_holds(text: &Value, digest: &str) -> bool {
    names(&found_in(ORDINARY, text), digest)
}

/// The same for the unattended sentence.
pub fn unattended_confirmation_holds(text: &Value, digest: &str) -> bool {
    names(&found_in(UNATTENDED, text), digest)
}

// ---- the record ----

pub fn serialize_record(record: &Value) -> Result<Vec<u8>, WorkflowError> {
    let mut out = dumps_with(record, &DumpOptions::INDENT2)?;
    out.push('\n');
    Ok(out.into_bytes())
}

/// A UTC timestamp of the exact form, naming a date and time that exist.
pub(crate) fn is_timestamp(value: &Value) -> bool {
    let Value::Str(text) = value else {
        return false;
    };
    let form = b"0000-00-00T00:00:00Z";
    let matches = |(given, form): (u8, &u8)| match form {
        b'0' => given.is_ascii_digit(),
        _ => given == *form,
    };
    text.len() == form.len()
        && text.bytes().zip(form).all(matches)
        // `fromisoformat` takes 24:00:00 for the next midnight, `strptime` does not.
        && &text[11..13] != "24"
        && !matches!(fromisoformat(text), Parsed::Invalid)
}

/// The problems of an adoption record; none when the loader accepts it. The adoption runs it on
/// what it has built, so a record the loader would refuse is never written.
pub fn check_record(record: &Value) -> Vec<String> {
    let Value::Dict(items) = record else {
        return vec![format!("the record is not an object: {}", shown(record))];
    };
    let mut problems = Vec::new();
    for (key, _) in items {
        if !RECORD_KEYS.contains(&key.as_str()) {
            let key = shown(&Value::Str(key.clone()));
            problems.push(format!("unknown record key {key}"));
        }
    }
    let values = RECORD_KEYS.map(|key| {
        let value = record.get(key);
        if value.is_none() {
            problems.push(format!("record key {key} is missing"));
        }
        value
    });
    let [Some(version), Some(sha256), Some(adopted_at), Some(confirmation), Some(policy)] = values
    else {
        return problems;
    };
    if !problems.is_empty() {
        return problems;
    }
    if int_within(version, SCHEMA_VERSION, SCHEMA_VERSION) != Some(true) {
        problems.push(format!(
            "record schema_version must be the integer {SCHEMA_VERSION}"
        ));
    }
    if !is_timestamp(adopted_at) {
        problems.push(format!(
            "record adopted_at is not a UTC timestamp: {}",
            shown(adopted_at)
        ));
    }
    let inner = policy_errors(policy);
    if !inner.is_empty() {
        problems.extend(inner.iter().map(|p| format!("record policy: {p}")));
        return problems;
    }
    // A valid policy has a digest; an empty one would match no sentence.
    let digest = digest_of(policy).unwrap_or_default();
    if !matches!(sha256, Value::Str(given) if *given == digest) {
        problems.push("record sha256 is not the digest of its policy".to_owned());
    }
    let ordinary = found_in(ORDINARY, confirmation);
    let unattended = found_in(UNATTENDED, confirmation);
    let unnamed = "record confirmation does not name its policy".to_owned();
    if policy.get("unattended").is_some() {
        // Either kind, every sentence naming the digest.
        if !names(&[ordinary, unattended].concat(), &digest) {
            problems.push(unnamed);
        }
    } else if !unattended.is_empty() {
        problems.push(
            "record confirmation is the unattended sentence, but the policy \
             has no unattended key"
                .to_owned(),
        );
    } else if !names(&ordinary, &digest) {
        problems.push(unnamed);
    }
    if problems.is_empty()
        && !serialize_record(record).is_ok_and(|bytes| bytes.len() <= RECORD_LIMIT)
    {
        problems.push(format!("the record is larger than {RECORD_LIMIT} bytes"));
    }
    problems
}

// ---- reading ----

pub fn directory(target: &Path) -> PathBuf {
    os::py_join(target, Path::new(DIRECTORY))
}

pub fn policy_path(target: &Path) -> PathBuf {
    os::py_join(&directory(target), Path::new(POLICY_FILE))
}

pub fn record_path(target: &Path) -> PathBuf {
    os::py_join(&directory(target), Path::new(RECORD_FILE))
}

/// What is about to be done to a file. A test makes one of them fail or changes the files first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Open,
    Write,
    Sync,
    Chmod,
    Replace,
    OpenFolder,
    SyncFolder,
    Unlink,
}

type Before<'a> = &'a dyn Fn(Step, &Path) -> io::Result<()>;

fn nothing(_: Step, _: &Path) -> io::Result<()> {
    Ok(())
}

/// The bytes of a regular file of at most `limit` bytes, opened without following a link;
/// `None` when nothing is there.
fn read(path: &Path, limit: usize, before: Before) -> Checked<Option<Vec<u8>>> {
    let name = os::py_name(path);
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(O_NOFOLLOW | O_NONBLOCK);
    let opened = before(Step::Open, path).and_then(|()| options.open(path));
    let file = match opened.map_err(|e| (e.raw_os_error(), is_not_found(&e))) {
        Ok(file) => file,
        Err((None, _)) => return Err("ValueError"), // a NUL in the path
        Err((_, true) | (Some(ENOTDIR), _)) => return Ok(Ok(None)),
        Err(_) if os::py_is_symlink(path) => return Ok(Err(format!("{name} is a link"))),
        Err((Some(errno), _)) => {
            let why = strerror(errno);
            return Ok(Err(format!("{name} cannot be opened: {why}")));
        }
    };
    let content = || -> io::Result<Result<Option<Vec<u8>>, String>> {
        if !file.metadata()?.is_file() {
            return Ok(Err(format!("{name} is not a regular file")));
        }
        let mut data = Vec::new();
        (&file).take(limit as u64 + 1).read_to_end(&mut data)?;
        if data.len() > limit {
            return Ok(Err(format!("{name} is larger than {limit} bytes")));
        }
        Ok(Ok(Some(data)))
    };
    Ok(content().unwrap_or_else(|e| {
        let why = strerror(e.raw_os_error().unwrap_or(0));
        Err(format!("{name} cannot be read: {why}"))
    }))
}

/// The policy's state and the mode in force. Never fails, never writes.
pub fn load(target: &Path) -> PolicyState {
    load_with(target, &nothing)
}

fn load_with(target: &Path, before: Before) -> PolicyState {
    load_inner(target, before).unwrap_or_else(|class| {
        PolicyState::invalid(vec![format!("the policy could not be read: {class}")])
    })
}

/// The error is the class of the exception Python raises.
fn load_inner(target: &Path, before: Before) -> Result<PolicyState, &'static str> {
    if os::py_is_symlink(&directory(target)) {
        return Ok(PolicyState::invalid(vec![format!("{DIRECTORY} is a link")]));
    }
    let data = read(&policy_path(target), POLICY_LIMIT, before)?;
    let record_there = record_path(target).symlink_metadata().is_ok();
    let data = match data {
        Ok(Some(data)) => data,
        Ok(None) if record_there => return Ok(PolicyState::new(State::FileMissing)),
        Ok(None) => return Ok(PolicyState::new(State::Absent)),
        Err(problem) => return Ok(PolicyState::invalid(vec![problem])),
    };
    let policy = match parse(&data)? {
        Ok(policy) => policy,
        Err(problem) => return Ok(PolicyState::invalid(vec![problem])),
    };
    let problems = policy_errors(&policy);
    if !problems.is_empty() {
        return Ok(PolicyState::invalid(problems));
    }
    let digest = digest_of(&policy).map_err(|e| e.class())?;
    let found = |state| PolicyState {
        policy: Some(policy.clone()),
        digest: Some(digest.clone()),
        ..PolicyState::new(state)
    };
    if !record_there {
        return Ok(found(State::NotAdopted));
    }
    let refused = |problems| PolicyState {
        problems,
        ..found(State::RecordInvalid)
    };
    let raw = match read(&record_path(target), RECORD_LIMIT, before)? {
        Ok(Some(raw)) => raw,
        Ok(None) => return Ok(refused(vec![format!("{RECORD_FILE} is missing")])),
        Err(problem) => return Ok(refused(vec![problem])),
    };
    let record = match parse(&raw)? {
        Ok(record) => record,
        Err(problem) => return Ok(refused(vec![problem])),
    };
    let problems = check_record(&record);
    if !problems.is_empty() {
        return Ok(refused(problems));
    }
    let adopted_at = Some(member(&record, "adopted_at"));
    if member(&record, "sha256") != digest {
        return Ok(PolicyState {
            adopted_at,
            ..found(State::Changed)
        });
    }
    let confirmation = record.get("confirmation").unwrap_or(&Value::None);
    let holds = unattended_confirmation_holds(confirmation, &digest);
    Ok(PolicyState {
        mode: member(&policy, "mode"),
        adopted_at,
        unattended: policy.get("unattended").filter(|_| holds).cloned(),
        ..found(State::Adopted)
    })
}

// ---- adoption ----

/// A refusal to adopt: the cause and the one step to take. Nothing was written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub cause: String,
    pub step: String,
}

/// Why [`apply`] wrote no record.
#[derive(Clone, Debug, PartialEq)]
pub enum ApplyError {
    Refusal(Refusal),
    /// Any other Python exception.
    Python(WorkflowError),
}

/// `shlex.quote(text)`
pub(crate) fn shell_quoted(text: &str) -> String {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b"%+,-./:=@_".contains(&b);
    if !text.is_empty() && text.bytes().all(safe) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', "'\"'\"'"))
}

pub fn adopt_command(target: &Path) -> String {
    let target = shell_quoted(&os::path_text(target));
    format!("{PROGRAM} adopt-retention-policy {target}")
}

/// The thresholds of a valid policy, as one line.
pub fn describe(policy: &Value) -> String {
    let none = Value::Dict(Vec::new());
    let thresholds = policy.get("thresholds").unwrap_or(&none);
    let mut parts = Vec::new();
    for (key, _, label) in THRESHOLDS {
        if thresholds.get(key).is_some() {
            let unit = match key {
                "finished_folder_mib" => " MiB",
                "finished_max_age_days" => " days",
                _ => "",
            };
            parts.push(format!("{label} {}{unit}", member(thresholds, key)));
        }
    }
    if parts.is_empty() {
        return "none".to_owned();
    }
    parts.join(", ")
}

/// Makes the replace durable. The record is already in place, so a failure is ignored.
fn sync_folder(folder: &Path, before: Before) {
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(O_DIRECTORY);
    let _ = before(Step::OpenFolder, folder)
        .and_then(|()| options.open(folder))
        .and_then(|opened| before(Step::SyncFolder, folder).and_then(|()| opened.sync_all()));
}

fn write_atomically(path: &Path, data: &[u8], before: Before) -> Result<(), WorkflowError> {
    let folder = os::py_parent(path);
    // `mkstemp` takes the folder's lexical absolute path.
    let absolute = py_abspath(&folder).map_err(|e| oserror(&e, None, None))?;
    let prefix = format!(".{}.", os::py_name(path));
    let (temporary, file) = SystemTempRoot
        .make_file(Some(&absolute), &prefix, ".tmp")
        .map_err(|e| oserror(&e, Some(&last_attempt().unwrap_or(absolute)), None))?;
    if let Err(error) = fill_and_replace(&temporary, file, path, data, before) {
        let removed = before(Step::Unlink, &temporary).and_then(|()| fs::remove_file(&temporary));
        return Err(match removed {
            Err(e) if !is_not_found(&e) => oserror(&e, Some(&temporary), None),
            _ => error,
        });
    }
    sync_folder(&folder, before);
    Ok(())
}

fn fill_and_replace(
    temporary: &Path,
    mut file: File,
    path: &Path,
    data: &[u8],
    before: Before,
) -> Result<(), WorkflowError> {
    before(Step::Write, temporary)
        .and_then(|()| file.write_all(data))
        .and_then(|()| before(Step::Sync, temporary))
        .and_then(|()| file.sync_all())
        .map_err(|e| oserror(&e, None, None))?;
    drop(file);
    before(Step::Chmod, temporary)
        .and_then(|()| fs::set_permissions(temporary, Permissions::from_mode(0o644)))
        .map_err(|e| oserror(&e, Some(temporary), None))?;
    before(Step::Replace, temporary)
        .and_then(|()| fs::rename(temporary, path))
        .map_err(|e| oserror(&e, Some(temporary), Some(path)))
}

/// The loaded state, or a [`Refusal`] when there is no valid file to adopt.
pub fn usable_policy(target: &Path) -> Result<PolicyState, Refusal> {
    let state = load(target);
    if state.policy.is_some() {
        return Ok(state);
    }
    let again = adopt_command(target);
    if state.problems.is_empty() {
        return Err(Refusal {
            cause: format!("there is no retention policy file at {DIRECTORY}/{POLICY_FILE}"),
            step: format!("write {DIRECTORY}/{POLICY_FILE}, then run {again} to preview it"),
        });
    }
    let shown = state.problems.len().min(PROBLEM_LIMIT);
    let problems = state.problems[..shown].join("; ");
    Err(Refusal {
        cause: format!("the retention policy file is refused: {problems}"),
        step: format!("fix {DIRECTORY}/{POLICY_FILE} as named, then run {again} to preview it"),
    })
}

/// Writes the adoption record for the file `state` holds, when `confirmation` names its digest,
/// and returns the record. A [`Refusal`] comes before anything is written.
pub fn apply(
    target: &Path,
    state: &PolicyState,
    confirmation: &OsStr,
) -> Result<Value, ApplyError> {
    apply_with(target, state, confirmation, &SystemClock, &nothing)
}

fn apply_with(
    target: &Path,
    state: &PolicyState,
    confirmation: &OsStr,
    clock: &dyn Clock,
    before: Before,
) -> Result<Value, ApplyError> {
    let refuse = |cause: &str, step: String| {
        let cause = cause.to_owned();
        Err(ApplyError::Refusal(Refusal { cause, step }))
    };
    let again = adopt_command(target);
    if os::py_is_symlink(&directory(target)) {
        return refuse(
            &format!("{DIRECTORY} is a link"),
            format!("replace {DIRECTORY} with a directory"),
        );
    }
    let existing = record_path(target);
    match existing.symlink_metadata() {
        Ok(found) if !found.is_file() => {
            return refuse(
                &format!("{DIRECTORY}/{RECORD_FILE} exists and is not a regular file"),
                format!("remove {DIRECTORY}/{RECORD_FILE}, then run {again} again"),
            )
        }
        Err(e) if e.raw_os_error().is_none() => {
            let message = "lstat: embedded null character in path";
            return Err(ApplyError::Python(WorkflowError::builtin(
                "ValueError",
                message,
            )));
        }
        Err(e) if !is_not_found(&e) => {
            return Err(ApplyError::Python(oserror(&e, Some(&existing), None)))
        }
        _ => {}
    }
    let (Some(policy), Some(digest)) = (&state.policy, &state.digest) else {
        let message = "argument of type 'NoneType' is not a container or iterable";
        return Err(ApplyError::Python(type_error(message)));
    };
    let has_key = policy.get("unattended").is_some();
    // An argument that is not UTF-8 holds surrogates in Python. No sentence can contain one, so a
    // replacement character finds the same sentences; the record is refused below.
    let given = confirmation.to_string_lossy();
    let ordinary = found(ORDINARY, &given);
    let unattended = found(UNATTENDED, &given);
    if !ordinary.is_empty() && !unattended.is_empty() {
        return refuse(
            "--confirm mixes the ordinary and the unattended adoption sentence",
            format!(
                "run {again} to see the one sentence for this policy, then run it again \
                 with --confirm holding only that sentence"
            ),
        );
    }
    if has_key && !ordinary.is_empty() {
        return refuse(
            "the policy file has an unattended key, and only the unattended sentence adopts it",
            format!(
                "run {again} to see the sentence '{}', then run it again with --confirm",
                unattended_sentence(digest)
            ),
        );
    }
    if !unattended.is_empty() && !has_key {
        return refuse(
            "--confirm holds the unattended sentence, but the policy file has no unattended key",
            format!(
                "run {again} to see the sentence for this policy, then run it again \
                 with --confirm"
            ),
        );
    }
    if !names(if has_key { &unattended } else { &ordinary }, digest) {
        return refuse(
            "--confirm does not contain the sentence for this policy's digest",
            format!(
                "run {again} to see the digest and the sentence, then run it again \
                 with --confirm"
            ),
        );
    }
    let step = "give --confirm as the one sentence only";
    let refused = |problem: &str| {
        let cause = format!("the adoption record would be refused: {problem}");
        refuse(&cause, step.to_owned())
    };
    let Some(confirmation) = confirmation.to_str() else {
        return refused("the record holds a lone surrogate");
    };
    let values = [
        Value::int(SCHEMA_VERSION),
        Value::Str(digest.clone()),
        Value::Str(clock.utc_now_stamp()),
        Value::Str(confirmation.to_owned()),
        policy.clone(),
    ];
    let keys = RECORD_KEYS.map(str::to_owned);
    let record = Value::Dict(keys.into_iter().zip(values).collect());
    if let Some(problem) = check_record(&record).first() {
        return refused(problem);
    }
    let bytes = serialize_record(&record).map_err(ApplyError::Python)?;
    write_atomically(&existing, &bytes, before).map_err(ApplyError::Python)?;
    Ok(record)
}

// ---- the block of `status --retention` and `doctor --retention` ----

/// The one step that leaves `state`; a `ValueError` for `Adopted`, which needs none.
pub fn step_for(state: State, target: &Path) -> Result<String, WorkflowError> {
    let adopt = adopt_command(target);
    Ok(match state {
        State::NotAdopted | State::Changed | State::RecordInvalid => adopt,
        State::Invalid => {
            format!("fix {DIRECTORY}/{POLICY_FILE} as named, then run {adopt} to preview it")
        }
        State::FileMissing => format!(
            "restore {DIRECTORY}/{POLICY_FILE}, or remove {DIRECTORY}/{RECORD_FILE} \
             if the policy is withdrawn"
        ),
        State::Absent => format!(
            "write {DIRECTORY}/{POLICY_FILE} with mode \"cleanup\" or \"both\" \
             (docs/retention.md shows the file), then run {adopt}"
        ),
        State::Adopted => {
            let message = format!("no step leaves the state '{state}'");
            return Err(WorkflowError::builtin("ValueError", message));
        }
    })
}

/// The lines printed before the retention report; none without a file and a record. No `next:`
/// line is unindented, so `status` keeps its one.
pub fn block(state: &PolicyState, target: &Path) -> Vec<String> {
    // `Absent` has no words, `Adopted` no step.
    let (Some(words), Ok(step)) = (state.state.words(), step_for(state.state, target)) else {
        return if state.state == State::Adopted {
            adopted_block(state, target)
        } else {
            Vec::new()
        };
    };
    let mut lines = vec![format!(
        "retention policy: {} ({words}); mode off is in force",
        state.state
    )];
    let shown = state.problems.iter().take(PROBLEM_LIMIT);
    lines.extend(shown.map(|problem| format!("  problem: {problem}")));
    if state.problems.len() > PROBLEM_LIMIT {
        let more = state.problems.len() - PROBLEM_LIMIT;
        lines.push(format!("  and {more} more"));
    }
    lines.extend(unattended_lines(state, target, false));
    lines.push(format!("  next: {step}"));
    lines
}

fn adopted_block(state: &PolicyState, target: &Path) -> Vec<String> {
    let mut last = "  this Manager release reads the policy and, for notify and both, evaluates \
                    its thresholds in verify and doctor; it sends nothing, and cleans up only when \
                    retention-cleanup runs with --confirm"
        .to_owned();
    if state
        .unattended
        .as_ref()
        .is_some_and(|u| is_on(u, "cleanup"))
    {
        last.push_str(" or, under the adopted unattended policy, with --unattended");
    }
    let mut lines = vec![
        format!(
            "retention policy: adopted, mode {} (digest {}, adopted {})",
            state.mode,
            digest_shown(state.digest.as_deref().unwrap_or_default()),
            state.adopted_at.as_deref().unwrap_or_default()
        ),
        format!(
            "  thresholds: {}",
            describe(state.policy.as_ref().unwrap_or(&Value::None))
        ),
    ];
    lines.extend(unattended_lines(state, target, false));
    lines.push(last);
    lines
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    use workflow_core::clock::FixedClock;
    use workflow_pyvalue::value::loads;

    use super::*;

    const GOOD: &str = r#"{"schema_version": 1, "mode": "off"}"#;
    const EIO: i32 = 5;

    /// A managed repository with a valid policy file, removed when it goes out of scope.
    struct Target(PathBuf);

    impl Target {
        fn new() -> Self {
            let target = Target(SystemTempRoot.make_dir("retention-policy-").unwrap());
            fs::create_dir(directory(&target.0)).unwrap();
            fs::write(policy_path(&target.0), GOOD).unwrap();
            target
        }

        /// Adopts at a fixed time, with `before` called before every step.
        fn adopt(&self, confirmation: &OsStr, before: Before) -> Result<Value, ApplyError> {
            let clock = FixedClock::from_stamp("2026-11-18T10:00:00Z").unwrap();
            let state = load(&self.0);
            apply_with(&self.0, &state, confirmation, &clock, before)
        }

        fn names(&self) -> Vec<String> {
            let entries = fs::read_dir(directory(&self.0)).unwrap();
            let name = |e: io::Result<fs::DirEntry>| e.unwrap().file_name().into_string().unwrap();
            let mut names: Vec<_> = entries.map(name).collect();
            names.sort();
            names
        }
    }

    impl Drop for Target {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn good_digest() -> String {
        digest_of(&loads(GOOD).unwrap()).unwrap()
    }

    fn message(result: Result<Value, ApplyError>) -> (String, String) {
        match result.unwrap_err() {
            ApplyError::Refusal(refusal) => ("Refusal".to_owned(), refusal.cause),
            ApplyError::Python(e) => (e.class().to_owned(), e.message().to_owned()),
        }
    }

    #[test]
    fn the_record_is_written_beside_and_moved_into_place() {
        let target = Target::new();
        let steps = RefCell::new(Vec::new());
        let before = |step, path: &Path| {
            if step == Step::Write {
                let name = os::py_name(path);
                let random = name.strip_prefix(".retention-adoption.json.").unwrap();
                let random = random.strip_suffix(".tmp").unwrap();
                assert_eq!(random.len(), 8);
                let known = |b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_');
                assert!(random.bytes().all(known), "{name}");
                assert_eq!(path.parent(), Some(directory(&target.0).as_path()));
                assert_eq!(path.metadata()?.permissions().mode() & 0o7777, 0o600);
            }
            if step == Step::Replace {
                assert_eq!(path.metadata()?.permissions().mode() & 0o7777, 0o644);
            }
            steps.borrow_mut().push(step);
            Ok(())
        };
        let text = sentence(&good_digest());
        let record = target.adopt(OsStr::new(&text), &before).unwrap();
        let expected = [
            Step::Write,
            Step::Sync,
            Step::Chmod,
            Step::Replace,
            Step::OpenFolder,
            Step::SyncFolder,
        ];
        assert_eq!(*steps.borrow(), expected);
        let bytes = fs::read(record_path(&target.0)).unwrap();
        assert_eq!(bytes, serialize_record(&record).unwrap());
        assert_eq!(target.names(), [RECORD_FILE, POLICY_FILE]);
        let state = load(&target.0);
        assert_eq!(state.state, State::Adopted);
        assert_eq!(state.adopted_at.as_deref(), Some("2026-11-18T10:00:00Z"));
    }

    #[test]
    fn a_failed_step_leaves_the_old_record_and_no_temporary_file() {
        for (failing, both_paths) in [
            (Step::Write, None),
            (Step::Sync, None),
            (Step::Chmod, Some(false)),
            (Step::Replace, Some(true)),
        ] {
            let target = Target::new();
            let record = record_path(&target.0);
            fs::write(&record, "old").unwrap();
            let temporary = RefCell::new(String::new());
            let before = |step, path: &Path| {
                *temporary.borrow_mut() = os::path_text(path);
                if step == failing {
                    return Err(io::Error::from_raw_os_error(28));
                }
                Ok(())
            };
            let text = sentence(&good_digest());
            let (class, message) = message(target.adopt(OsStr::new(&text), &before));
            let mut expected = "[Errno 28] No space left on device".to_owned();
            if let Some(both) = both_paths {
                expected.push_str(&format!(": '{}'", temporary.borrow()));
                if both {
                    expected.push_str(&format!(" -> '{}'", record.display()));
                }
            }
            assert_eq!((class.as_str(), message), ("OSError", expected));
            assert_eq!(fs::read(&record).unwrap(), b"old");
            assert_eq!(target.names(), [RECORD_FILE, POLICY_FILE], "{failing:?}");
        }
    }

    #[test]
    fn a_failed_cleanup_hides_the_first_failure_unless_the_file_is_gone() {
        for (errno, class) in [(13, "PermissionError"), (2, "OSError")] {
            let target = Target::new();
            let before = |step, _: &Path| match step {
                Step::Sync => Err(io::Error::from_raw_os_error(EIO)),
                Step::Unlink => Err(io::Error::from_raw_os_error(errno)),
                _ => Ok(()),
            };
            let text = sentence(&good_digest());
            let found = message(target.adopt(OsStr::new(&text), &before));
            assert_eq!(found.0, class);
            assert!(!record_path(&target.0).exists());
        }
    }

    #[test]
    fn a_failed_sync_of_the_folder_is_ignored() {
        for failing in [Step::OpenFolder, Step::SyncFolder] {
            let target = Target::new();
            let before = |step, _: &Path| match step == failing {
                true => Err(io::Error::from_raw_os_error(EIO)),
                false => Ok(()),
            };
            let text = sentence(&good_digest());
            target.adopt(OsStr::new(&text), &before).unwrap();
            assert_eq!(load(&target.0).state, State::Adopted);
        }
    }

    #[test]
    fn a_folder_that_vanished_names_the_temporary_file() {
        let target = Target::new();
        let state = load(&target.0);
        fs::remove_dir_all(directory(&target.0)).unwrap();
        let text = sentence(&good_digest());
        let (class, message) = message(apply(&target.0, &state, OsStr::new(&text)));
        assert_eq!(class, "FileNotFoundError");
        let folder = directory(&target.0);
        let start = format!(
            "[Errno 2] No such file or directory: '{}/.retention-adoption.json.",
            folder.display()
        );
        assert!(message.starts_with(&start), "{message}");
        assert!(message.ends_with(".tmp'"), "{message}");
        assert!(!folder.exists());
    }

    #[test]
    fn a_confirmation_that_is_not_utf8_is_refused_before_any_step() {
        let target = Target::new();
        let untouched = |step, _: &Path| panic!("{step:?}");
        let right = [sentence(&good_digest()).as_bytes(), b" \xff"].concat();
        let (class, cause) = message(target.adopt(OsStr::from_bytes(&right), &untouched));
        assert_eq!(class, "Refusal");
        assert_eq!(
            cause,
            "the adoption record would be refused: the record holds a lone surrogate"
        );
        // The sentence is looked for first.
        for wrong in [&b"\xff"[..], b"Adopt the retention policy \xff."] {
            let (_, cause) = message(target.adopt(OsStr::from_bytes(wrong), &untouched));
            assert_eq!(
                cause,
                "--confirm does not contain the sentence for this policy's digest"
            );
        }
        assert_eq!(target.names(), [POLICY_FILE]);
    }

    #[test]
    fn special_files_are_refused_without_blocking() {
        let target = Target::new();
        let policy = policy_path(&target.0);
        fs::remove_file(&policy).unwrap();
        let made = Command::new("mkfifo").arg(&policy).status().unwrap();
        assert!(made.success());
        let refused = "retention-policy.json is not a regular file";
        assert_eq!(load(&target.0).problems, [refused]);
        fs::remove_file(&policy).unwrap();
        let _socket = UnixListener::bind(&policy).unwrap();
        let refused = "retention-policy.json cannot be opened: No such device or address";
        assert_eq!(load(&target.0).problems, [refused]);
        // A regular file whose first bytes cannot be read.
        let read = read(Path::new("/proc/self/mem"), POLICY_LIMIT, &nothing);
        let refused = "mem cannot be read: Input/output error";
        assert_eq!(read, Ok(Err(refused.to_owned())));
    }

    #[test]
    fn a_file_that_changes_before_it_is_opened() {
        let target = Target::new();
        let (policy, record) = (policy_path(&target.0), record_path(&target.0));
        let text = sentence(&good_digest());
        target.adopt(OsStr::new(&text), &nothing).unwrap();

        let vanishing = |_, path: &Path| match path == record {
            true => fs::remove_file(path),
            false => Ok(()),
        };
        let state = load_with(&target.0, &vanishing);
        assert_eq!(state.state, State::RecordInvalid);
        assert_eq!(state.problems, ["retention-adoption.json is missing"]);
        assert_eq!(
            (state.mode.as_str(), state.digest),
            ("off", Some(good_digest()))
        );

        let linked = |_, path: &Path| {
            fs::remove_file(path)?;
            symlink("/dev/null", path)
        };
        let state = load_with(&target.0, &linked);
        assert_eq!(state.problems, ["retention-policy.json is a link"]);
        assert_eq!(state.state, State::Invalid);

        fs::remove_file(&policy).unwrap();
        fs::write(&policy, GOOD).unwrap();
        let growing = |_, path: &Path| fs::write(path, " ".repeat(POLICY_LIMIT + 1));
        let state = load_with(&target.0, &growing);
        assert_eq!(
            state.problems,
            ["retention-policy.json is larger than 4096 bytes"]
        );
    }

    #[test]
    fn a_target_that_is_not_utf8_is_quoted_with_its_surrogates() {
        let target = Path::new(OsStr::from_bytes(b"/t/\xff"));
        assert_eq!(
            adopt_command(target),
            "workflow-manager adopt-retention-policy '/t/\\udcff'"
        );
    }
}
