//! Where the URL and the API key come from. The key is held in memory and shown nowhere.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os::{path_text, py_exists, py_join, py_normalize, read_text};
use workflow_core::pyfmt::{py_strip, splitlines};

use crate::runtime::{self, expanduser_text};

/// A replacement for the process environment.
pub type Environment = BTreeMap<OsString, OsString>;

const CONFIG_DIR: &str = "SIGNALHUB_CONFIG_DIR";
const URL: &str = "SIGNALHUB_URL";
const API_KEY: &str = "SIGNALHUB_API_KEY";
const API_KEY_FILE: &str = "SIGNALHUB_API_KEY_FILE";

/// What [`find_credentials`] found and where it looked.
#[derive(Clone, Default)]
pub struct Credentials {
    pub url: Option<String>,
    pub url_source: Option<String>,
    pub key: Option<String>,
    pub key_source: Option<String>,
    /// The kill switch file exists.
    pub disabled: bool,
    pub disabled_path: Option<String>,
    /// Every place it looked at, in order.
    pub tried: Vec<String>,
    pub warnings: Vec<String>,
}

impl Credentials {
    pub fn configured(&self) -> bool {
        let given = |value: &Option<String>| value.as_ref().is_some_and(|v| !v.is_empty());
        given(&self.url) && given(&self.key)
    }
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("url", &self.url.as_deref().map(redact_url))
            .field("url_source", &self.url_source)
            .field("key", &self.key.as_ref().map(|_| "..."))
            .field("key_source", &self.key_source)
            .field("disabled", &self.disabled)
            .field("disabled_path", &self.disabled_path)
            .field("tried", &self.tried)
            .field("warnings", &self.warnings)
            .finish()
    }
}

/// The value of a variable; an empty one counts as not set.
fn variable(env: Option<&Environment>, name: &str) -> Option<OsString> {
    match env {
        Some(env) => env.get(OsStr::new(name)).cloned(),
        None => std::env::var_os(name),
    }
    .filter(|value| !value.is_empty())
}

/// `$SIGNALHUB_CONFIG_DIR`, else `.config/signalhub` below `home`, else below the user's home
/// (from the process environment, whatever `env` says). A `RuntimeError` when there is none.
pub fn config_dir(
    env: Option<&Environment>,
    home: Option<&Path>,
) -> Result<PathBuf, WorkflowError> {
    if let Some(directory) = variable(env, CONFIG_DIR) {
        return Ok(py_normalize(Path::new(&directory)));
    }
    let home = match home {
        Some(home) => home.to_owned(),
        None => runtime::home()?,
    };
    Ok(py_join(&home, Path::new(".config/signalhub")))
}

/// The first line of a file without the blanks around it; `None` when that is empty or the file
/// cannot be read as UTF-8. With `check_mode`, a file that others may read adds a warning there,
/// also when it is empty. A path with a NUL is a `ValueError`.
fn first_line(
    path: &Path,
    check_mode: Option<&mut Vec<String>>,
) -> Result<Option<String>, WorkflowError> {
    refuse_nul_path(path, None)?;
    let Ok(text) = read_text(path) else {
        return Ok(None);
    };
    if let Some(warnings) = check_mode {
        let Ok(metadata) = std::fs::metadata(path) else {
            return Ok(None);
        };
        if metadata.mode() & 0o077 != 0 {
            warnings.push(format!(
                "the key file {} is readable by group or others",
                path_text(path)
            ));
        }
    }
    let line = splitlines(py_strip(&text), false)
        .first()
        .map_or("", |line| py_strip(line));
    Ok((!line.is_empty()).then(|| line.to_owned()))
}

/// Find the URL and the key.
///
/// - URL: `$SIGNALHUB_URL`, the setting `notifications.url`, the first line of `url` in the
///   configuration directory.
/// - Key: `$SIGNALHUB_API_KEY`, the file that `$SIGNALHUB_API_KEY_FILE` names, the file that the
///   setting `notifications.api_key_file` names, `api-key` in the configuration directory.
/// - The file `disabled` in the configuration directory is the kill switch.
///
/// `~` stands for the home directory in the setting only, not in the variables.
pub fn find_credentials(
    env: Option<&Environment>,
    url_setting: Option<&str>,
    api_key_file_setting: Option<&str>,
    home: Option<&Path>,
) -> Result<Credentials, WorkflowError> {
    let directory = config_dir(env, home)?;
    let text = |value: OsString| value.to_string_lossy().into_owned();
    let mut found = Credentials::default();

    let switch = directory.join("disabled");
    if py_exists(&switch) {
        found.disabled = true;
        found.disabled_path = Some(path_text(&switch));
    }

    found.tried.push(format!("${URL}"));
    if let Some(url) = variable(env, URL) {
        (found.url, found.url_source) = (Some(text(url)), Some(format!("${URL}")));
    } else {
        found.tried.push("notifications.url".to_owned());
        if let Some(url) = url_setting.filter(|url| !url.is_empty()) {
            found.url = Some(url.to_owned());
            found.url_source = Some("notifications.url".to_owned());
        } else {
            let path = directory.join("url");
            found.tried.push(path_text(&path));
            found.url = first_line(&path, None)?;
            found.url_source = found.url.as_ref().map(|_| path_text(&path));
        }
    }

    found.tried.push(format!("${API_KEY}"));
    if let Some(key) = variable(env, API_KEY) {
        (found.key, found.key_source) = (Some(text(key)), Some(format!("${API_KEY}")));
        return Ok(found);
    }
    let mut candidates = Vec::new();
    if let Some(file) = variable(env, API_KEY_FILE) {
        candidates.push((format!("${API_KEY_FILE}"), py_normalize(Path::new(&file))));
    }
    if let Some(file) = api_key_file_setting.filter(|file| !file.is_empty()) {
        let file = OsString::from_vec(expanduser_text(file.as_bytes())?);
        let path = py_normalize(Path::new(&file));
        candidates.push(("notifications.api_key_file".to_owned(), path));
    }
    let last = directory.join("api-key");
    candidates.push((path_text(&last), last));
    for (label, path) in candidates {
        let shown = match path_text(&path) {
            text if text == label => label,
            text => format!("{label} ({text})"),
        };
        found.tried.push(shown.clone());
        found.key = first_line(&path, Some(&mut found.warnings))?;
        if found.key.is_some() {
            found.key_source = Some(shown);
            break;
        }
    }
    Ok(found)
}

/// What [`redact_url`] gives for an address that it cannot cut safely.
pub const URL_NOT_SHOWN: &str = "(not shown: it has an @ outside the user part)";

/// `url` without its user info (`user:password@`), whatever the case of its scheme and up to the last `@`
/// before the host. An address that still has an `@` can hold a password that was not written
/// percent-encoded: [`URL_NOT_SHOWN`] stands for all of it.
pub fn redact_url(url: &str) -> String {
    let has = |scheme: &&str| {
        let start = url.get(..scheme.len());
        start.is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    };
    let start = ["http://", "https://"].into_iter().find(has);
    let (scheme, rest) = url.split_at(start.map_or(0, str::len));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let user = rest[..end].rfind('@').filter(|_| start.is_some());
    let shown = &rest[user.map_or(0, |at| at + 1)..];
    if shown.contains('@') {
        return URL_NOT_SHOWN.to_owned();
    }
    format!("{scheme}{shown}")
}
