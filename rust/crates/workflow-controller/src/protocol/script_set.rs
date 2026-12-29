//! The Workflow's own script set: the files of the installation record that belong to it, each
//! read once. What runs is a copy of the bytes that were read and digested here, never the file
//! in the target.

use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use workflow_core::pyfmt::decode_text_mode;
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    is_not_found, oserror_text, path_text, py_join, strerror, O_NOFOLLOW,
};

use super::{failed, string, ProtocolError, Res, SCRIPT_KEY};
use crate::errors::{ControllerError, ErrorKind};
use crate::value::{loads, Value};
use crate::workflow_contract::NATIVE_EXECUTABLE_KEY;

pub const INSTALLATION_RECORD: &str = ".workflow-manager/installation.json";
const O_NONBLOCK: i32 = 0o4000;

/// The digest of each script: the identity of a script set.
pub type Digests = BTreeMap<String, String>;

/// "managed files" when `keys` name the native executable, else "managed scripts".
pub fn managed_word<'a>(keys: impl IntoIterator<Item = &'a str>) -> &'static str {
    if keys.into_iter().any(|key| key == NATIVE_EXECUTABLE_KEY) {
        "managed files"
    } else {
        "managed scripts"
    }
}

/// The keys of `managed` that belong to the script set, sorted: exactly `scripts/<name>.py`, one
/// folder deep and not a test, or exactly [`NATIVE_EXECUTABLE_KEY`]. A `managed` that is not an
/// object lists nothing.
pub fn qualifying_script_keys(managed: &Value) -> Vec<String> {
    let Value::Dict(entries) = managed else {
        return Vec::new();
    };
    let keys = entries.iter().map(|(key, _)| key.as_str());
    let mut keys: Vec<String> = keys.filter(|key| qualifies(key)).map(Into::into).collect();
    keys.sort();
    keys
}

fn qualifies(key: &str) -> bool {
    if key == NATIVE_EXECUTABLE_KEY {
        return true;
    }
    let name = key.strip_prefix("scripts/");
    let stem = name.and_then(|name| name.strip_suffix(".py"));
    stem.is_some_and(|stem| {
        !stem.is_empty() && !stem.contains(['/', '\0']) && !stem.ends_with("_test")
    })
}

/// Whether `managed` lists the protocol script, which makes a release a protocol target.
pub fn protocol_script_listed(managed: &Value) -> bool {
    qualifying_script_keys(managed)
        .iter()
        .any(|key| key == SCRIPT_KEY)
}

/// The script set as read from a target.
#[derive(Clone, Debug, Default)]
pub struct ScriptSet {
    /// Key and bytes, sorted by key.
    pub sources: Vec<(String, Vec<u8>)>,
    pub digests: Digests,
}

/// The `managed` field of the installation record; `Value::None` when the record or the field is
/// absent or not an object. A record that cannot be read is refused, never taken as absent.
pub fn read_managed(root: &Path) -> Res<Value> {
    let path = py_join(root, Path::new(INSTALLATION_RECORD));
    let shown = path_text(&path);
    let refused = |what: &str, problem: String| {
        let message = format!("the installation record {shown} {what} ({problem})");
        let evidence = vec![("path", string(&shown)), ("error", string(problem))];
        failed(message, "protocol_installation_unreadable", evidence)
    };
    let unreadable = |problem: String| refused("cannot be read", problem);
    let opened = OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(&path);
    let mut file = match opened {
        Ok(file) => file,
        Err(e) if is_not_found(&e) => return Ok(Value::None),
        Err(e) => return Err(unreadable(oserror_text(&e, Some(&path), None)).into()),
    };
    let on_fd = |e: std::io::Error| ProtocolError::from(unreadable(oserror_text(&e, None, None)));
    let kind = file.metadata().map_err(on_fd)?.file_type();
    if kind.is_dir() {
        let e = std::io::Error::from_raw_os_error(21);
        return Err(unreadable(oserror_text(&e, Some(&path), None)).into());
    }
    if !kind.is_file() {
        return Err(unreadable("not a regular file".to_owned()).into());
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(on_fd)?;
    let raw = decode_text_mode(&bytes).map_err(|e| unreadable(e.to_string()))?;
    let record = loads(&raw).map_err(|e| refused("is not JSON", e.message().to_owned()))?;
    Ok(match record.get("managed") {
        Some(managed @ Value::Dict(_)) => managed.clone(),
        _ => Value::None,
    })
}

/// Refuse a script set whose bytes are not those that the installation record names. A caller that is
/// bound to earlier digests compares those first: a release that changed has its own answer.
pub fn require_recorded(managed: &Value, scripts: &ScriptSet) -> Res<()> {
    let mut digests = scripts.digests.iter();
    digests.try_for_each(|(key, digest)| check_record(managed, key, digest))
}

/// Hold a script that is about to run to the digest that the installation record has for it.
fn check_record(managed: &Value, key: &str, digest: &str) -> Res<()> {
    let recorded = match managed.get(key).and_then(|entry| entry.get("sha256")) {
        Some(Value::Str(recorded)) if is_sha256(recorded) => recorded,
        _ => {
            let message =
                format!("the installation record has no valid sha256 for {key}; nothing was run");
            let evidence = vec![("path", string(key))];
            return Err(failed(message, "protocol_executable_record_invalid", evidence).into());
        }
    };
    if recorded == digest {
        return Ok(());
    }
    let message = format!(
        "the Workflow script {key} differs from the installation record (record {recorded}, file \
         {digest}); nothing was run. If the file is the release's own, the record is wrong: \
         `workflow-manager --release-version VERSION update TARGET` with the installed release writes it \
         again, and refuses when a file was edited"
    );
    let evidence = vec![
        ("path", string(key)),
        ("recorded_sha256", string(recorded)),
        ("observed_sha256", string(digest)),
    ];
    Err(failed(message, "protocol_script_modified", evidence).into())
}

fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Read each qualifying file of `managed` once and digest it. A listed file that is missing or
/// not a regular file is refused by name; nothing else in the target is looked at. With
/// `verify_record` every file must have the digest of the record; a caller that runs the bytes uses
/// that, or [`require_recorded`] later.
pub fn script_set(root: &Path, managed: &Value, verify_record: bool) -> Res<ScriptSet> {
    let mut set = ScriptSet::default();
    for key in qualifying_script_keys(managed) {
        let because = |what: &str, e: std::io::Error| {
            let errno = e.raw_os_error();
            let why = errno.map_or_else(|| e.to_string(), strerror);
            modified(&key, &format!("cannot be {what} ({why})"))
        };
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(O_NOFOLLOW | O_NONBLOCK)
            .open(py_join(root, Path::new(&key)))
            .map_err(|e| because("opened", e))?;
        if !file.metadata().map_err(|e| because("read", e))?.is_file() {
            return Err(modified(&key, "is not a regular file").into());
        }
        let mut data = Vec::new();
        file.read_to_end(&mut data)
            .map_err(|e| because("read", e))?;
        let digest = sha256_hex(&data);
        set.sources.push((key.clone(), data));
        set.digests.insert(key, digest);
    }
    if verify_record {
        require_recorded(managed, &set)?;
    }
    Ok(set)
}

/// The digests of `root`'s script set, from the record and the files alone: no script runs, so it
/// also serves an installation that has drifted. `None` when something cannot be read.
pub fn managed_digests(root: &Path) -> Res<Option<Digests>> {
    let read = read_managed(root).and_then(|managed| script_set(root, &managed, false));
    match read {
        Ok(set) => Ok(Some(set.digests)),
        Err(ProtocolError::Refused(e)) if e.kind.is_a(ErrorKind::WorkflowProtocolFailedError) => {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn modified(key: &str, problem: &str) -> ControllerError {
    let message = format!("the Workflow script {key} {problem}; nothing was run");
    let evidence = vec![("path", string(key))];
    failed(message, "protocol_script_modified", evidence)
}
