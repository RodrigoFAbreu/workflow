//! The tester's results: the reader of `RESULTS.json`, the entries for the flows that it leaves out,
//! and the logs. Nothing that the tester made is opened through a symlink.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use workflow_core::errors::WorkflowError;
use workflow_core::pure_state::verifier::git_blob_sha1;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{oserror, oserror_text, path_text, py_join};
use workflow_core::pyfmt::posixpath::normpath;
use workflow_core::pyfmt::{decode_utf8_strict, py_repr_list};

use super::checklist::Flow;
use super::shapes::cut;
use super::{
    string, Refusal, RefusalKind, Result, CAUSE_LEFT_OUT, CAUSE_TIMEOUT, REASONS,
    REASON_ENVIRONMENT, STATUSES, STATUS_FAILED, STATUS_PASSED,
};
use crate::runtime::evidence;
use crate::value::{
    dict_from_pairs, duplicate_keys, loads_with_pairs_hook, HookError, Pairs, Value,
};

pub const RESULTS_FILE: &str = "RESULTS.json";
/// How much of `RESULTS.json` or of a log is read into memory.
pub const MAX_RESULTS_BYTES: usize = 1 << 20;
pub const LOG_EXCERPT_CHARS: usize = 2000;
/// How many characters of a tester's summary enter the Controller.
pub const SUMMARY_LIMIT: usize = 2000;

const CHUNK: usize = 1 << 16;
const O_NONBLOCK: i32 = 0o4000;
const O_NOFOLLOW: i32 = 0o400000;

/// Sorted, as a refusal names them.
const REQUIRED_KEYS: [&str; 4] = ["flow_id", "log", "status", "summary"];
const OPTIONAL_KEY: &str = "reason";

/// One result. `log_content` is the bytes of a log that the Controller writes itself, for a flow
/// that the tester left out; the caller writes it before it is read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub flow_id: String,
    pub status: String,
    pub summary: String,
    pub reason: Option<String>,
    pub log_path: PathBuf,
    pub log_digest: String,
    pub log_content: Option<Vec<u8>>,
    pub rerun: Option<String>,
}

pub fn sha256_bytes(data: &[u8]) -> String {
    sha256_hex(data)
}

/// The Git blob id of `data`.
pub fn git_blob_id(data: &[u8]) -> String {
    git_blob_sha1(data)
}

/// One `os.read`.
fn read_some(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    loop {
        match file.read(buffer) {
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            answer => return answer,
        }
    }
}

/// The first `most` bytes, from one read.
pub(super) fn read_start(file: &mut File, most: usize) -> Result<Vec<u8>, WorkflowError> {
    let mut data = vec![0; most];
    let count = read_some(file, &mut data).map_err(|e| oserror(&e, None, None))?;
    data.truncate(count);
    Ok(data)
}

/// Opens a regular file without following a symlink, and without waiting for the writer of a FIFO.
/// The caller has looked at the components above it. An `OSError` or a `ValueError`.
pub(crate) fn open_regular(path: &Path) -> Result<File, WorkflowError> {
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(O_NOFOLLOW | O_NONBLOCK);
    let file = options
        .open(path)
        .map_err(|e| oserror(&e, Some(path), None))?;
    let info = file.metadata().map_err(|e| oserror(&e, None, None))?;
    if !info.is_file() {
        let message = format!("{} is not a regular file", path_text(path));
        return Err(WorkflowError::builtin("ValueError", message));
    }
    Ok(file)
}

/// The sha256 of a regular file, read without following a symlink.
pub fn sha256_file(path: &Path) -> Result<String, WorkflowError> {
    let mut file = open_regular(path)?;
    digest_of(&mut file).map_err(|e| oserror(&e, None, None))
}

/// The sha256 of what is left to read, taken in pieces.
pub(crate) fn digest_of(file: &mut File) -> io::Result<String> {
    let mut digest = Sha256::new();
    let mut chunk = vec![0; CHUNK];
    loop {
        match read_some(file, &mut chunk)? {
            0 => break,
            count => digest.update(&chunk[..count]),
        }
    }
    let digest = digest.finalize();
    Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
}

fn invalid(detail: impl AsRef<str>, facts: Vec<(&str, Value)>) -> Refusal {
    let detail = detail.as_ref();
    let mut items = vec![("detail", string(detail))];
    items.extend(facts);
    Refusal {
        kind: RefusalKind::ResultsInvalid,
        message: format!("the tester's results cannot be used: {detail}"),
        evidence: evidence(items),
    }
}

/// `output_dir/name`, after an `lstat` of every component: none is a symlink, the path stays inside
/// `output_dir`, and the last one is a regular file. Nothing is opened.
fn checked_file(output_dir: &Path, name: &Value, what: &str) -> Result<PathBuf> {
    let shown = name.py_repr()?;
    let name = match name {
        Value::Str(name) if !name.is_empty() && !name.contains('\0') => name,
        _ => return Err(invalid(format!("{what} {shown} is not a file name"), vec![]).into()),
    };
    let refuse = |why: &str| {
        let detail = format!("{what} {shown} {why}");
        Err(invalid(detail, vec![("name", string(name))]).into())
    };
    let normal = normpath(name.as_bytes());
    let candidate = String::from_utf8_lossy(&normal);
    if candidate.starts_with('/')
        || candidate.starts_with("../")
        || matches!(&*candidate, ".." | ".")
    {
        return refuse("is outside the output folder");
    }
    let mut current = output_dir.to_owned();
    let mut regular = false;
    for part in candidate.split('/') {
        current = py_join(&current, Path::new(part));
        let kind = match std::fs::symlink_metadata(&current) {
            Ok(info) => info.file_type(),
            Err(error) => {
                let error = oserror_text(&error, Some(&current), None);
                return refuse(&format!("cannot be read ({error})"));
            }
        };
        if kind.is_symlink() {
            return refuse("is, or passes through, a symlink");
        }
        regular = kind.is_file();
    }
    if !regular {
        return refuse("is not a regular file");
    }
    Ok(current)
}

fn read_results_file(path: &Path) -> Result<Vec<u8>> {
    let mut file = open_regular(path).map_err(|error| {
        let detail = format!("{RESULTS_FILE} cannot be read ({})", error.message());
        invalid(detail, vec![])
    })?;
    let data = read_start(&mut file, MAX_RESULTS_BYTES + 1)?;
    if data.len() > MAX_RESULTS_BYTES {
        let detail = format!("{RESULTS_FILE} is larger than {MAX_RESULTS_BYTES} bytes");
        return Err(invalid(detail, vec![]).into());
    }
    Ok(data)
}

fn no_duplicate_keys(pairs: Pairs) -> Result<Value, String> {
    let duplicates = duplicate_keys(&pairs);
    if duplicates.is_empty() {
        Ok(dict_from_pairs(pairs))
    } else {
        Err(format!("duplicate key(s) {}", py_repr_list(&duplicates)))
    }
}

/// The document, or the text of what `json.loads` raises. A lone surrogate and a document that nests
/// too deep, which Python reads, are refused here as well (D-006, D-011).
fn decode(data: &[u8]) -> Result<Value, String> {
    let text = decode_utf8_strict(data).map_err(|error| error.to_string())?;
    loads_with_pairs_hook(&text, no_duplicate_keys).map_err(|error| match error {
        HookError::Loads(error) => error.to_string(),
        HookError::Hook(error) => error,
    })
}

fn is_one_of(value: &Value, texts: &[&str]) -> bool {
    matches!(value, Value::Str(text) if texts.contains(&text.as_str()))
}

fn texts_repr(texts: &[&str]) -> String {
    let texts: Vec<String> = texts.iter().map(|text| (*text).to_owned()).collect();
    py_repr_list(&texts)
}

/// One entry of the file; `seen` holds the flows of the entries before it.
fn validate_entry(
    output_dir: &Path,
    position: usize,
    raw: &Value,
    known: &BTreeSet<&str>,
    seen: &mut BTreeSet<String>,
) -> Result<Entry> {
    let place = format!("entry {position}");
    let Value::Dict(items) = raw else {
        return Err(invalid(format!("{place} is not an object"), vec![]).into());
    };
    let keys: BTreeSet<&str> = items.iter().map(|(key, _)| key.as_str()).collect();
    let strings = |keys: &[&str]| Value::List(keys.iter().map(|key| string(*key)).collect());
    let is_known = |key: &&str| REQUIRED_KEYS.contains(key) || *key == OPTIONAL_KEY;
    let unknown: Vec<&str> = keys.iter().copied().filter(|key| !is_known(key)).collect();
    if !unknown.is_empty() {
        let detail = format!("{place} has unknown key(s) {}", texts_repr(&unknown));
        return Err(invalid(detail, vec![("unknown_keys", strings(&unknown))]).into());
    }
    let missing = REQUIRED_KEYS.into_iter().filter(|key| !keys.contains(key));
    let missing: Vec<&str> = missing.collect();
    if !missing.is_empty() {
        let detail = format!("{place} lacks {}", texts_repr(&missing));
        return Err(invalid(detail, vec![("missing_keys", strings(&missing))]).into());
    }
    let field = |key: &str| raw.get(key).unwrap_or(&Value::None);
    let flow = field("flow_id");
    let refuse = |detail: String| Err(invalid(detail, vec![("flow_id", flow.clone())]).into());
    let flow_id = match flow {
        Value::Str(id) if known.contains(id.as_str()) => id,
        _ => {
            let shown = flow.py_repr()?;
            return refuse(format!("{place} names {shown}, which is no checklist flow"));
        }
    };
    if !seen.insert(flow_id.clone()) {
        return refuse(format!("{flow_id} has more than one entry"));
    }
    let status = match field("status") {
        Value::Str(status) if STATUSES.contains(&status.as_str()) => status,
        other => {
            let (shown, statuses) = (other.py_repr()?, texts_repr(&STATUSES));
            return refuse(format!(
                "{flow_id}: status {shown} is neither of {statuses}"
            ));
        }
    };
    let Value::Str(summary) = field("summary") else {
        return refuse(format!("{flow_id}: summary is not a string"));
    };
    let reason = field(OPTIONAL_KEY);
    if status == STATUS_FAILED && !is_one_of(reason, &REASONS) {
        let reasons = texts_repr(&REASONS);
        return refuse(format!(
            "{flow_id}: a failed entry needs a reason, one of {reasons}"
        ));
    }
    if status == STATUS_PASSED && keys.contains(OPTIONAL_KEY) {
        return refuse(format!("{flow_id}: a passed entry carries no reason"));
    }
    let log_path = checked_file(output_dir, field("log"), &format!("{flow_id}: log"))?;
    let log_digest = match sha256_file(&log_path) {
        Ok(digest) => digest,
        Err(error) => {
            let error = error.message();
            return refuse(format!("{flow_id}: log cannot be read ({error})"));
        }
    };
    Ok(Entry {
        flow_id: flow_id.clone(),
        status: status.clone(),
        summary: bounded_summary(summary),
        reason: match reason {
            Value::Str(reason) => Some(reason.clone()),
            _ => None,
        },
        log_path,
        log_digest,
        log_content: None,
        rerun: None,
    })
}

/// The entries of `output_dir/RESULTS.json`, each with the digest of its log. A flow without an
/// entry is no fault: [`complete_entries`] adds it.
pub fn validate_results(output_dir: &Path, flows: &[Flow]) -> Result<Vec<Entry>> {
    if std::fs::symlink_metadata(py_join(output_dir, Path::new(RESULTS_FILE))).is_err() {
        return Err(invalid(format!("{RESULTS_FILE} was not written"), vec![]).into());
    }
    let path = checked_file(output_dir, &string(RESULTS_FILE), RESULTS_FILE)?;
    let data = read_results_file(&path)?;
    let document = decode(&data).map_err(|error| {
        invalid(
            format!("{RESULTS_FILE} is not valid JSON ({error})"),
            vec![],
        )
    })?;
    let Value::List(document) = document else {
        let detail = format!("{RESULTS_FILE} must be a list of entries");
        return Err(invalid(detail, vec![]).into());
    };
    let known: BTreeSet<&str> = flows.iter().map(|flow| flow.flow_id.as_str()).collect();
    let mut seen = BTreeSet::new();
    let entries = document.iter().enumerate();
    entries
        .map(|(position, raw)| validate_entry(output_dir, position, raw, &known, &mut seen))
        .collect()
}

/// The summary, cut to [`SUMMARY_LIMIT`] characters with a mark that says how many are left out.
pub fn bounded_summary(summary: &str) -> String {
    let kept = cut(summary, SUMMARY_LIMIT);
    match summary[kept.len()..].chars().count() {
        0 => summary.to_owned(),
        1 => format!("{kept}[... 1 character omitted]"),
        omitted => format!("{kept}[... {omitted} characters omitted]"),
    }
}

/// The Controller's summary of a flow that the tester left out.
pub fn not_run_summary(cause: &str) -> &'static str {
    if cause == CAUSE_TIMEOUT {
        "not run: the tester ended at the timeout"
    } else {
        "not run: the tester left this flow out of the results file"
    }
}

pub fn not_run_log_name(flow_id: &str) -> String {
    format!("{flow_id}.not-run.log")
}

/// The log that the Controller writes for a flow without an entry.
pub fn not_run_log(
    flow: &Flow,
    cause: &str,
    job_id: &str,
    timeout_seconds: Option<i64>,
) -> Vec<u8> {
    let mut text = format!(
        "{}\nflow: {} ({})\njob: {job_id}\n",
        not_run_summary(cause),
        flow.flow_id,
        flow.label
    );
    if let Some(seconds) = timeout_seconds.filter(|_| cause == CAUSE_TIMEOUT) {
        text += &format!("functional.timeout_seconds: {seconds}\n");
    }
    text.into_bytes()
}

/// One entry for each flow, in the order of the checklist. A flow that the tester left out failed for
/// its environment. `log_dir` is where the Controller writes the logs of those flows: never the output
/// folder, where the tester could have put a symlink.
pub fn complete_entries(
    log_dir: &Path,
    flows: &[Flow],
    entries: &[Entry],
    timed_out: bool,
    job_id: &str,
    timeout_seconds: Option<i64>,
) -> Vec<Entry> {
    let cause = if timed_out {
        CAUSE_TIMEOUT
    } else {
        CAUSE_LEFT_OUT
    };
    let complete = |flow: &Flow| {
        // Of two entries for a flow, Python's dict keeps the last.
        let written = entries.iter().rfind(|entry| entry.flow_id == flow.flow_id);
        written.cloned().unwrap_or_else(|| {
            let content = not_run_log(flow, cause, job_id, timeout_seconds);
            Entry {
                flow_id: flow.flow_id.clone(),
                status: STATUS_FAILED.to_owned(),
                summary: not_run_summary(cause).to_owned(),
                reason: Some(REASON_ENVIRONMENT.to_owned()),
                log_path: py_join(log_dir, Path::new(&not_run_log_name(&flow.flow_id))),
                log_digest: sha256_bytes(&content),
                log_content: Some(content),
                rerun: None,
            }
        })
    };
    flows.iter().map(complete).collect()
}

/// `data.decode("utf-8", errors="backslashreplace")`
fn decode_escaped(data: &[u8]) -> String {
    let mut text = String::with_capacity(data.len());
    for chunk in data.utf8_chunks() {
        text.push_str(chunk.valid());
        for byte in chunk.invalid() {
            text.push_str(&format!("\\x{byte:02x}"));
        }
    }
    text
}

/// The last `limit` characters of the entry's log, of which at most the first [`MAX_RESULTS_BYTES`]
/// are read. Empty when the log cannot be opened.
pub fn log_excerpt(entry: &Entry, limit: usize) -> Result<String, WorkflowError> {
    let text = match &entry.log_content {
        Some(content) => decode_escaped(content),
        None => match open_regular(&entry.log_path) {
            Ok(mut file) => decode_escaped(&read_start(&mut file, MAX_RESULTS_BYTES)?),
            Err(_) => return Ok(String::new()),
        },
    };
    // `text[-0:]` is the whole text.
    let start = limit
        .checked_sub(1)
        .and_then(|back| text.char_indices().rev().nth(back))
        .map_or(0, |(start, _)| start);
    Ok(text[start..].to_owned())
}
