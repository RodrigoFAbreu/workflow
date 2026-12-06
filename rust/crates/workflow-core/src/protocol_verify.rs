//! Slice P3 of the protocol port: the state read and the `verify` operation of
//! `workflow_protocol.py` (Workflow 2.29.19).
//!
//! `read_state_and_config` (the one protocol read that maps an `OSError` to `state_unreadable`:
//! a read-only, never-created `O_NOFOLLOW` open of the state lock and a shared `flock` around the
//! two `_load_json` reads), `load_valid_state`, the check helpers (`_check`,
//! `_default_version_check`, `_refusal_detail`, `_is_check_refusal`), the checkpoint proof
//! (`_checkpoint_start_descendant`, `prove_checkpoint_completions`, a custom tie-break predicate
//! handed to the native `discover_trailer_commits`) and `op_verify`, the `verify` operation's
//! result value (the CLI envelope is slice P8).
//!
//! Everything below the operation is reused: `state_reader::load_json`, `validate_state` (3b),
//! `validate_config` and `load_config`, `discover_trailer_commits`,
//! `checkpoint_commit_claims_complete`, `is_ancestor`, the gate policy's `verify_check`, and
//! `validate_review_round_counts` (`pure_state::review_counts`, ported with this slice).
//!
//! Arguments are decoded JSON values (a hand-edited state, D-011): a value of the wrong type is
//! CPython 3.14's own exception, through `pyfmt::ops`.

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::constants as c;
use crate::errors::WorkflowError;
use crate::gate_policy::GatePolicy;
use crate::gate_policy_history::{verify_check, Gp, GpCache};
use crate::git::{Captured, GitError, GitRunner};
use crate::git_state::{is_ancestor, read_json_at_commit_or_empty};
use crate::git_transitions::checkpoint_commit_claims_complete;
use crate::git_transitions_5c::discover_trailer_commits;
use crate::git_transitions_5c_claims::load_config;
use crate::protocol_constants as k;
use crate::protocol_helpers::{is_workflow_error, ProtocolError, Raised};
use crate::pure_state::config::validate_config;
use crate::pure_state::review_counts::validate_review_round_counts;
use crate::pure_state::validate_state::validate_state;
use crate::pyfmt::ops::{py_get, py_in, py_items, py_iter, py_key, py_subscript, Hashing, PyKey};
use crate::pyfmt::os::{is_not_found, oserror, py_join, O_NOFOLLOW};
use crate::pyfmt::{decode_text_mode, py_eq, py_repr_bytes, py_repr_value, py_str_value};
use crate::pyfmt::{py_strip, py_truthy};
use crate::pyjson;
use crate::state_io::{flock_blocking, state_lock_path};
use crate::state_reader::load_json;
use crate::wferr::Error;

type R<T> = Result<T, Error>;

fn s(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// `x in <frozenset of str>`: the needle is hashed as a set element first (a list or a dict is
/// the `TypeError`), and only a `str` is ever a member.
fn in_str_frozenset(needle: &Value, set: &[&str]) -> Result<bool, WorkflowError> {
    Ok(match py_key(needle, Hashing::SetElement)? {
        PyKey::Str(text) => set.contains(&text.as_str()),
        _ => false,
    })
}

/// `d.get(key)` for any decoded key: `d` must be a dict (`AttributeError` otherwise, looked up
/// before the key is hashed), then the key is hashed as a dict key; a key that is not a `str`
/// is never one of a JSON object's keys.
fn dict_get<'a>(d: &'a Value, key: &Value) -> Result<Option<&'a Value>, WorkflowError> {
    py_get(d, "")?;
    Ok(match py_key(key, Hashing::DictKey)? {
        PyKey::Str(text) => d.as_object().and_then(|o| o.get(&text)),
        _ => None,
    })
}

// ---------------------------------------------------------------------------------------------
// Reading the state
// ---------------------------------------------------------------------------------------------

/// The `try` body of `read_state_and_config`: the lock (opened read-only and never created, a
/// missing one is no lock), the shared `flock`, then `_load_json` of the state and the config.
/// The descriptor is closed when this returns (the `finally`).
fn load_under_shared_lock(
    repo_root: &Path,
) -> Result<(Option<Value>, Option<Value>), WorkflowError> {
    let lock_path = state_lock_path(repo_root, Path::new(c::STATE_LOCK_PATH));
    let state_path = py_join(repo_root, Path::new(c::DEFAULT_STATE_PATH));
    let config_path = py_join(repo_root, Path::new(c::DEFAULT_CONFIG_PATH));
    // `os.open(lock_path, os.O_RDONLY | O_NOFOLLOW)`: a symbolic link is `ELOOP`.
    let lock = match OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW)
        .open(&lock_path)
    {
        Ok(f) => Some(f),
        Err(e) if is_not_found(&e) => None,
        Err(e) => return Err(oserror(&e, Some(&lock_path), None)),
    };
    if let Some(f) = &lock {
        flock_blocking(f, true).map_err(|e| oserror(&e, None, None))?;
    }
    let state = load_json(&state_path)?;
    let config = load_json(&config_path)?;
    drop(lock);
    Ok((state, config))
}

/// `read_state_and_config(repo_root)`: `WORKFLOW_STATE.json` and the raw `WORKFLOW_CONFIG.json`
/// (`None` when absent), read under a shared lock on `WORKFLOW_STATE.lock`. An `OSError` is
/// `state_unreadable` without `native`, a `CorruptJsonError` `state_unreadable` with it; anything
/// else (a `UnicodeDecodeError`, the digit-limit `ValueError`) propagates. A missing state, a
/// state that is not an object and a config that is not an object are `state_unreadable`.
pub fn read_state_and_config(repo_root: &Path) -> Result<(Value, Option<Value>), Raised> {
    let (state, config) = match load_under_shared_lock(repo_root) {
        Ok(loaded) => loaded,
        Err(e) if e.is_a("OSError") => {
            return Err(ProtocolError::new(
                "state_unreadable",
                format!("cannot read the Workflow state: {}", e.message()),
                None,
            )
            .into())
        }
        Err(e) if e.class() == "CorruptJsonError" => {
            let message = e.message().to_owned();
            return Err(
                ProtocolError::new("state_unreadable", message, Some(Error::Workflow(e))).into(),
            );
        }
        Err(e) => return Err(e.into()),
    };
    let Some(state) = state else {
        return Err(ProtocolError::new(
            "state_unreadable",
            format!("{} does not exist", c::DEFAULT_STATE_PATH),
            None,
        )
        .into());
    };
    if !state.is_object() {
        return Err(ProtocolError::new(
            "state_unreadable",
            format!("{} is not a JSON object", c::DEFAULT_STATE_PATH),
            None,
        )
        .into());
    }
    if config.as_ref().is_some_and(|v| !v.is_object()) {
        return Err(ProtocolError::new(
            "state_unreadable",
            format!("{} is not a JSON object", c::DEFAULT_CONFIG_PATH),
            None,
        )
        .into());
    }
    Ok((state, config))
}

/// `load_valid_state(repo_root)`: the state, read and validated by `validate_state(state)` (no
/// registry, no repository checks); a Workflow refusal is `state_invalid` with `native`, any
/// other exception propagates.
pub fn load_valid_state(git: &dyn GitRunner, repo_root: &Path) -> Result<Value, Raised> {
    let (state, _config) = read_state_and_config(repo_root)?;
    match validate_state(&state, None, None, git, &GatePolicy::new(git)) {
        Ok(()) => Ok(state),
        Err(e) if is_workflow_error(&e) => {
            let message = e.message();
            Err(ProtocolError::new("state_invalid", message, Some(e)).into())
        }
        Err(e) => Err(e.into()),
    }
}

// ---------------------------------------------------------------------------------------------
// The check helpers
// ---------------------------------------------------------------------------------------------

/// `_check(check_id, status, detail)`: `{"id", "status", "detail"}`, the values as given.
pub fn check_value(check_id: Value, status: Value, detail: Value) -> Value {
    let mut out = Map::new();
    out.insert("id".to_owned(), check_id);
    out.insert("status".to_owned(), status);
    out.insert("detail".to_owned(), detail);
    Value::Object(out)
}

fn check(check_id: &str, status: &str, detail: impl Into<String>) -> Value {
    check_value(s(check_id), s(status), Value::String(detail.into()))
}

/// `_default_version_check(repo_root, config, checks)`: `skip` unless a `config_valid` check
/// passed; `warn` for a default in `NEW_WORK_RETIRED_VERSIONS` (a frozenset: the default is
/// hashed), else `pass`. A `None` config is `load_config(repo_root)`'s.
pub fn default_version_check(
    git: &dyn GitRunner,
    repo_root: &Path,
    config: Option<&Value>,
    checks: &Value,
) -> R<Value> {
    let check_id = "default_workflow_version";
    let mut config_valid = false;
    for entry in py_iter(checks)? {
        if py_eq(py_subscript(&entry, "id")?, &s("config_valid"))
            && py_eq(py_subscript(&entry, "status")?, &s("pass"))
        {
            config_valid = true;
            break;
        }
    }
    if !config_valid {
        return Ok(check(check_id, "skip", "the configuration is unreadable"));
    }
    let loaded;
    let config = match config {
        Some(v) => v,
        None => {
            loaded = load_config(git, repo_root, Path::new(c::DEFAULT_CONFIG_PATH))?;
            &loaded
        }
    };
    let default_version = py_get(config, "default_workflow_version")?
        .cloned()
        .unwrap_or(Value::Null);
    if in_str_frozenset(&default_version, c::NEW_WORK_RETIRED_VERSIONS)? {
        return Ok(check(
            check_id,
            "warn",
            format!(
                "default_workflow_version is {}: new work items are refused. {}",
                py_repr_value(&default_version),
                c::RETIRED_DEFAULT_NEXT_STEP
            ),
        ));
    }
    Ok(check(
        check_id,
        "pass",
        format!(
            "default_workflow_version {} admits new work items",
            py_repr_value(&default_version)
        ),
    ))
}

/// The `CalledProcessError` an error is (`isinstance`, so through attached attributes too).
fn called_process(e: &Error) -> Option<&GitError> {
    match e {
        Error::Git(g @ GitError::CalledProcess { .. }) => Some(g),
        Error::Carried(inner, _) => called_process(inner),
        _ => None,
    }
}

/// `(exc.stderr or "").strip()` and whether it is truthy: text strips Unicode whitespace, bytes
/// ASCII whitespace; a bytes value prints as its `repr` in the f-string.
fn stripped_stderr(stderr: &Captured) -> Option<String> {
    match stderr {
        Captured::Text(text) => {
            let stripped = py_strip(text);
            (!stripped.is_empty()).then(|| stripped.to_owned())
        }
        Captured::Bytes(b) => {
            let ws = |c: &u8| matches!(c, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c);
            let start = b.iter().position(|c| !ws(c))?;
            let end = b.iter().rposition(|c| !ws(c)).map_or(start, |i| i + 1);
            Some(py_repr_bytes(&b[start..end]))
        }
    }
}

/// `_refusal_detail(exc)`: a `CalledProcessError` is `git <cmd> failed: <stderr or returncode>`
/// (its `cmd` already starts with `git`, so the text reads `git git ...`, and a bytes `stderr`
/// prints as `b'...'`); anything else `<Class>: <message>`.
pub fn refusal_detail(exc: &Raised) -> String {
    if let Raised::Native(e) = exc {
        if let Some(GitError::CalledProcess {
            returncode,
            cmd,
            stderr,
            ..
        }) = called_process(e)
        {
            let tail = stripped_stderr(stderr).unwrap_or_else(|| returncode.to_string());
            return format!("git {} failed: {tail}", cmd.join(" "));
        }
    }
    format!("{}: {}", exc.class_name(), exc.message())
}

/// `_is_check_refusal(exc)`: a Workflow exception or a `CalledProcessError` fails a check;
/// anything else propagates as `internal_error`.
pub fn is_check_refusal(exc: &Raised) -> bool {
    match exc {
        Raised::Protocol(_) => false,
        Raised::Native(e) => is_workflow_error(e) || e.is_called_process(),
    }
}

fn is_refusal(e: &Error) -> bool {
    is_workflow_error(e) || e.is_called_process()
}

// ---------------------------------------------------------------------------------------------
// The checkpoint proof
// ---------------------------------------------------------------------------------------------

/// `_checkpoint_start_descendant(repo_root, commit, checkpoint_id, starts)`: `True` when the
/// checkpoint has no recorded start (`starts.get(checkpoint_id) is None`), else whether `commit`
/// differs from the start and descends from it (`git merge-base --is-ancestor`). `starts` maps
/// checkpoint ids to `str` start commits, as `prove_checkpoint_completions` builds it.
pub fn checkpoint_start_descendant(
    git: &dyn GitRunner,
    repo_root: &Path,
    commit: &str,
    checkpoint_id: &Value,
    starts: &Value,
) -> R<bool> {
    let start = match dict_get(starts, checkpoint_id)? {
        None | Some(Value::Null) => return Ok(true),
        Some(Value::String(start)) => start,
        Some(other) => unreachable!("a start commit is a str, not {other}"),
    };
    Ok(commit != start && is_ancestor(git, repo_root, start, commit)?)
}

/// `_checkpoint_commit_claims_complete(root, commit, checkpoint_id, work_item_id)` for any
/// `work_item_id`: the native function for a `str`; any other id is never a key of the
/// committed state's `work_items` (only `None` reaches here: a `None` id matches the commits
/// without a work-item trailer), so the answer is `False` once `work_items.get` has run.
fn claims_complete(
    git: &dyn GitRunner,
    root: &Path,
    commit: &str,
    checkpoint_id: &str,
    work_item_id: &Value,
) -> R<bool> {
    if let Value::String(id) = work_item_id {
        return checkpoint_commit_claims_complete(git, root, commit, checkpoint_id, id);
    }
    let state = read_json_at_commit_or_empty(git, root, commit, c::DEFAULT_STATE_PATH)?;
    let items = py_get(&state, "work_items")?
        .cloned()
        .unwrap_or_else(empty_object);
    dict_get(&items, work_item_id)?;
    Ok(false)
}

fn not_reachable(message: String) -> Error {
    Error::workflow("CheckpointNotReachableError", message)
}

/// `prove_checkpoint_completions(work_item, repo_root, base_commit, only=None)`: every checkpoint
/// recorded `COMPLETE` (all of them, or those `only` names; `None` is `Value::Null`) has a
/// reachable `Workflow-Checkpoint` commit that strictly descends from its recorded
/// `start_commit`. The discovery's tie-break is `_checkpoint_commit_claims_complete` AND
/// `_checkpoint_start_descendant`.
pub fn prove_checkpoint_completions(
    git: &dyn GitRunner,
    work_item: &Value,
    repo_root: &Path,
    base_commit: &str,
    only: &Value,
) -> R<()> {
    let work_item_id = py_subscript(work_item, "work_item_id")?.clone();
    let checkpoints = match py_get(work_item, "checkpoints")? {
        Some(v) if py_truthy(v) => v.clone(),
        _ => empty_object(),
    };
    let mut starts = Map::new();
    for (checkpoint_id, entry) in py_items(&checkpoints)? {
        if let Some(Value::String(start)) = entry.as_object().and_then(|e| e.get("start_commit")) {
            starts.insert(checkpoint_id.clone(), s(start));
        }
    }
    let starts = Value::Object(starts);
    let mut verify = |root: &Path, commit: &str, checkpoint_id: &str, _candidates: &[String]| {
        Ok(
            claims_complete(git, root, commit, checkpoint_id, &work_item_id)?
                && checkpoint_start_descendant(git, root, commit, &s(checkpoint_id), &starts)?,
        )
    };
    let discovered = discover_trailer_commits(
        git,
        repo_root,
        "Workflow-Checkpoint",
        &work_item_id,
        base_commit,
        "HEAD",
        "AmbiguousCheckpointTrailerError",
        Some(&mut verify),
    )?;
    let id_text = py_str_value(&work_item_id);
    for (checkpoint_id, entry) in py_items(&checkpoints)? {
        if !only.is_null() && !py_in(&s(checkpoint_id), only)? {
            continue;
        }
        let complete = |entry: &Value| -> Result<bool, WorkflowError> {
            Ok(py_eq(
                py_get(entry, "status")?.unwrap_or(&Value::Null),
                &s("COMPLETE"),
            ))
        };
        let found = discovered.iter().find(|(id, _)| id == checkpoint_id);
        if complete(entry)? && found.is_none() {
            return Err(not_reachable(format!(
                "{id_text}/{checkpoint_id} is COMPLETE in state but no commit in \
                 {base_commit}..HEAD carries a matching Workflow-Checkpoint/Workflow-Work-Item \
                 trailer pair"
            )));
        }
        if complete(entry)? {
            let commit = &found.expect("a COMPLETE checkpoint was discovered").1;
            if !checkpoint_start_descendant(git, repo_root, commit, &s(checkpoint_id), &starts)? {
                return Err(not_reachable(format!(
                    "{id_text}/{checkpoint_id} is COMPLETE in state but its resolved completion \
                     commit {commit} does not strictly descend from the checkpoint's \
                     start_commit {}",
                    py_str_value(&starts[checkpoint_id.as_str()])
                )));
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// verify
// ---------------------------------------------------------------------------------------------

/// `Path.read_text()` then `json.loads` of the installation record: `Err` carries `str(exc)` of
/// the `OSError` or `ValueError` (`JSONDecodeError`, `UnicodeDecodeError`, the digit limit) the
/// check reports. The reader refuses what `DIV-FLOAT` and `DIV-LONE-SURROGATE` describe, with its
/// own text.
fn read_installation_record(path: &Path) -> Result<Value, String> {
    let bytes = match std::fs::File::open(path) {
        Err(e) => return Err(oserror(&e, Some(path), None).message().to_owned()),
        Ok(mut f) => {
            let mut bytes = Vec::new();
            if let Err(e) = std::io::Read::read_to_end(&mut f, &mut bytes) {
                // `open()` itself refuses a directory, with the filename; any other failure
                // comes from `read()` and has none.
                let filename = (e.kind() == std::io::ErrorKind::IsADirectory).then_some(path);
                return Err(oserror(&e, filename, None).message().to_owned());
            }
            bytes
        }
    };
    let text = decode_text_mode(&bytes).map_err(|e| e.to_string())?;
    pyjson::loads(&text).map_err(|e| e.message().to_owned())
}

/// `op_verify(repo_root, args)`: the `verify` operation's result, `{"healthy", "checks"}`, the
/// nine checks of `VERIFY_CHECK_IDS` in order. A check fails on a Workflow refusal or a
/// `CalledProcessError`; any other exception propagates (`internal_error` in the envelope).
pub fn op_verify(git: &dyn GitRunner, repo_root: &Path) -> R<Value> {
    let gate = GatePolicy::new(git);
    let mut checks: Vec<Value> = Vec::new();
    let (state, config) = match read_state_and_config(repo_root) {
        Ok((state, config)) => {
            checks.push(check(
                "state_readable",
                "pass",
                "the state and the config parse",
            ));
            (Some(state), config)
        }
        Err(Raised::Protocol(p)) => {
            checks.push(check("state_readable", "fail", p.message));
            (None, None)
        }
        Err(Raised::Native(e)) => return Err(e),
    };

    match &state {
        None => checks.push(check("state_valid", "skip", "the state is unreadable")),
        Some(st) => {
            let r = validate_state(st, None, Some(repo_root), git, &gate)
                .and_then(|()| validate_review_round_counts(st).map_err(Error::Workflow));
            match r {
                Ok(()) => checks.push(check(
                    "state_valid",
                    "pass",
                    "validate_state and validate_review_round_counts accept the state",
                )),
                Err(e) if is_refusal(&e) => {
                    checks.push(check("state_valid", "fail", refusal_detail(&e.into())))
                }
                Err(e) => return Err(e),
            }
        }
    }

    if state.is_none() {
        checks.push(check("config_valid", "skip", "the state is unreadable"));
    } else {
        let r = match &config {
            Some(cfg) => validate_config(cfg)
                .map(|()| "validate_config accepts the config")
                .map_err(Error::Workflow),
            None => load_config(git, repo_root, Path::new(c::DEFAULT_CONFIG_PATH))
                .map(|_| "no config file; the pre-activation default applies"),
        };
        match r {
            Ok(detail) => checks.push(check("config_valid", "pass", detail)),
            Err(e) if is_refusal(&e) => {
                checks.push(check("config_valid", "fail", refusal_detail(&e.into())))
            }
            Err(e) => return Err(e),
        }
    }

    let work_items = match &state {
        Some(st) => py_get(st, "work_items")?.cloned().unwrap_or(Value::Null),
        None => Value::Null,
    };
    match &state {
        None => checks.push(check(
            "active_item_resolvable",
            "skip",
            "the state is unreadable",
        )),
        Some(st) => {
            let active = py_get(st, "active_work_item_id")?
                .cloned()
                .unwrap_or(Value::Null);
            let member = match (&active, &work_items) {
                (Value::String(id), Value::Object(items)) => items.get(id),
                _ => None,
            };
            if active.is_null() {
                checks.push(check(
                    "active_item_resolvable",
                    "pass",
                    "no active work item",
                ));
            } else if let Some(item) = member {
                let terminal = match item {
                    Value::Object(_) => in_str_frozenset(
                        py_get(item, "phase")?.unwrap_or(&Value::Null),
                        c::TERMINAL_PHASES,
                    )?,
                    _ => true,
                };
                if terminal {
                    checks.push(check(
                        "active_item_resolvable",
                        "fail",
                        format!(
                            "active_work_item_id {} names a terminal or malformed work item",
                            py_repr_value(&active)
                        ),
                    ));
                } else {
                    checks.push(check(
                        "active_item_resolvable",
                        "pass",
                        format!("{} is non-terminal", py_str_value(&active)),
                    ));
                }
            } else {
                checks.push(check(
                    "active_item_resolvable",
                    "fail",
                    format!(
                        "active_work_item_id {} names no work item",
                        py_repr_value(&active)
                    ),
                ));
            }
        }
    }

    if state.is_none() {
        checks.push(check(
            "checkpoint_completions_provable",
            "skip",
            "the state is unreadable",
        ));
    } else if let Value::Object(items) = &work_items {
        let mut failures: Vec<String> = Vec::new();
        let mut proven: Vec<String> = Vec::new();
        let mut sorted: Vec<(&String, &Value)> = items.iter().collect();
        // `sorted(work_items.items())`: the keys are distinct `str`s, so values are never compared.
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        for (work_item_id, work_item) in sorted {
            if !work_item.is_object()
                || in_str_frozenset(
                    py_get(work_item, "phase")?.unwrap_or(&Value::Null),
                    c::TERMINAL_PHASES,
                )?
            {
                continue;
            }
            let complete = match py_get(work_item, "checkpoints")? {
                Some(Value::Object(cps)) => cps.values().any(|entry| {
                    entry
                        .as_object()
                        .and_then(|e| e.get("status"))
                        .is_some_and(|status| py_eq(status, &s("COMPLETE")))
                }),
                _ => false,
            };
            if !complete {
                continue;
            }
            let Some(Value::String(base_commit)) = py_get(work_item, "base_commit")? else {
                failures.push(format!(
                    "{work_item_id}: COMPLETE checkpoints but no base_commit"
                ));
                continue;
            };
            match prove_checkpoint_completions(git, work_item, repo_root, base_commit, &Value::Null)
            {
                Ok(()) => proven.push(work_item_id.clone()),
                Err(e) if is_refusal(&e) => {
                    failures.push(format!("{work_item_id}: {}", refusal_detail(&e.into())))
                }
                Err(e) => return Err(e),
            }
        }
        if failures.is_empty() {
            let tail = if proven.is_empty() {
                " (none recorded)".to_owned()
            } else {
                format!(" ({})", proven.join(", "))
            };
            checks.push(check(
                "checkpoint_completions_provable",
                "pass",
                format!("every COMPLETE checkpoint has a reachable trailer commit{tail}"),
            ));
        } else {
            checks.push(check(
                "checkpoint_completions_provable",
                "fail",
                failures.join("; "),
            ));
        }
    } else {
        checks.push(check(
            "checkpoint_completions_provable",
            "skip",
            "work_items is not an object",
        ));
    }

    let record_path = py_join(repo_root, Path::new(c::INSTALLATION_RECORD_PATH));
    // `Path.exists()`: `os.stat` through symbolic links; any `OSError` is `False`.
    if std::fs::metadata(&record_path).is_err() {
        checks.push(check(
            "installation_release_matches",
            "skip",
            "no installation record",
        ));
    } else {
        match read_installation_record(&record_path) {
            Err(text) => checks.push(check(
                "installation_release_matches",
                "fail",
                format!("the installation record is unreadable: {text}"),
            )),
            Ok(record) => {
                let version = match &record {
                    Value::Object(o) => o.get("workflow_version").cloned().unwrap_or(Value::Null),
                    _ => Value::Null,
                };
                if py_eq(&version, &s(k::WORKFLOW_RELEASE)) {
                    checks.push(check(
                        "installation_release_matches",
                        "pass",
                        format!("installed release {}", py_str_value(&version)),
                    ));
                } else {
                    checks.push(check(
                        "installation_release_matches",
                        "fail",
                        format!(
                            "the installation record names {}, these scripts are {}",
                            py_repr_value(&version),
                            k::WORKFLOW_RELEASE
                        ),
                    ));
                }
            }
        }
    }

    let ready = checks[..4].iter().all(|c| py_eq(&c["status"], &s("pass")));
    checks.push(if ready {
        check("protocol_ready", "pass", "checks 1-4 passed")
    } else {
        check("protocol_ready", "fail", "a check among 1-4 did not pass")
    });

    let cache = GpCache::new();
    let state_arg = state.clone().unwrap_or(Value::Null);
    let (status, detail) = match verify_check(Gp::new(git, &cache), repo_root, &state_arg) {
        Ok(pair) => pair,
        Err(e) if is_refusal(&e) => ("fail".to_owned(), refusal_detail(&e.into())),
        Err(e) => return Err(e),
    };
    checks.push(check("gate_policy", &status, detail));
    let checks_value = Value::Array(checks);
    let default_check = default_version_check(git, repo_root, config.as_ref(), &checks_value)?;
    let Value::Array(mut checks) = checks_value else {
        unreachable!("the checks are a list")
    };
    checks.push(default_check);
    let healthy = checks.iter().all(|c| {
        let id = c["id"].as_str().unwrap_or("");
        k::ADVISORY_VERIFY_CHECKS.contains(&id) || !py_eq(&c["status"], &s("fail"))
    });
    Ok(json!({"healthy": healthy, "checks": checks}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::FakeGit;

    fn cpe(stderr: Captured, returncode: i32) -> Raised {
        Raised::Native(Error::Git(GitError::CalledProcess {
            returncode,
            cmd: vec!["git".into(), "log".into()],
            stdout: Captured::Text(String::new()),
            stderr,
            positional_output: false,
        }))
    }

    #[test]
    fn refusal_detail_doubles_git_and_prints_bytes_as_their_repr() {
        assert_eq!(
            refusal_detail(&cpe(Captured::Text(" fatal: x\n".into()), 128)),
            "git git log failed: fatal: x"
        );
        assert_eq!(
            refusal_detail(&cpe(Captured::Bytes(b" fatal: x\n".to_vec()), 128)),
            "git git log failed: b'fatal: x'"
        );
        // whitespace-only bytes strip to `b''`, which is falsy: the return code shows
        assert_eq!(
            refusal_detail(&cpe(Captured::Bytes(b" \n".to_vec()), -9)),
            "git git log failed: -9"
        );
        assert_eq!(
            refusal_detail(&cpe(Captured::Text("\u{3000}".into()), 1)),
            "git git log failed: 1"
        );
        let wf = Raised::Native(Error::workflow("CorruptJsonError", "bad"));
        assert_eq!(refusal_detail(&wf), "CorruptJsonError: bad");
        assert!(is_check_refusal(&wf));
        assert!(is_check_refusal(&cpe(Captured::Text(String::new()), 1)));
        assert!(!is_check_refusal(&Raised::Native(Error::builtin(
            "KeyError", "'x'"
        ))));
        assert!(!is_check_refusal(&Raised::Protocol(ProtocolError::new(
            "refused", "m", None
        ))));
    }

    #[test]
    fn the_state_read_shares_the_lock_and_never_creates_it() {
        use std::sync::mpsc;
        use std::time::Duration;
        let root = crate::testdir::TestDir::new("p3-shared-lock");
        std::fs::create_dir_all(root.join("docs/ai-workflow")).unwrap();
        std::fs::write(root.join(c::DEFAULT_STATE_PATH), "{}").unwrap();
        // absent: read without a lock, and the lock is not created
        assert!(read_state_and_config(&root).is_ok());
        assert!(!root.join(c::STATE_LOCK_PATH).exists());
        // a reader holding LOCK_SH does not block a second reader (an exclusive lock would)
        std::fs::create_dir_all(root.join(".ai-review/runtime")).unwrap();
        std::fs::write(root.join(c::STATE_LOCK_PATH), "").unwrap();
        let holder = std::fs::File::open(root.join(c::STATE_LOCK_PATH)).unwrap();
        holder.lock_shared().unwrap();
        let (tx, rx) = mpsc::channel();
        let path = root.to_path_buf();
        std::thread::spawn(move || {
            let _ = tx.send(read_state_and_config(&path).is_ok());
        });
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(true));
        drop(holder);
    }

    #[test]
    fn start_descendant_without_a_start_runs_no_git() {
        let git = FakeGit::new();
        let starts = json!({"a": "s"});
        assert!(checkpoint_start_descendant(&git, Path::new("."), "c", &s("b"), &starts).unwrap());
        assert!(
            checkpoint_start_descendant(&git, Path::new("."), "c", &json!(1), &starts).unwrap()
        );
        assert!(!checkpoint_start_descendant(&git, Path::new("."), "s", &s("a"), &starts).unwrap());
        assert!(git.calls().is_empty());
        let e = checkpoint_start_descendant(&git, Path::new("."), "c", &json!([1]), &starts)
            .unwrap_err();
        assert_eq!(e.class_name(), "TypeError");
    }
}
