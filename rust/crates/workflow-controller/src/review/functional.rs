//! The command line and the settings of the functional tester, and what is read around its run.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{
    path_text, py_join, py_normalize, py_realpath, py_rglob_star, read_text, str_units,
    ReadTextFail,
};
use workflow_core::pyfmt::py_repr_str;
use workflow_platform::https::unquote;

use super::claude::{compare_argv, is_model_id, CLAUDE_EFFORTS, ISOLATION};
use super::{refuse, Result};
use crate::functional_review::{self, assert_writes_not_below_denies, Filesystem, Sandbox};
use crate::runtime::relative_to;
use crate::value::{loads, LoadsError, Value};

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// The only constructor of the tester's command line. `flags` hold its tools and its settings. A route
/// may name no effort, which is refused as an unknown one is.
pub fn functional_argv<'a>(
    binary: &Path,
    model: &str,
    effort: impl Into<Option<&'a str>>,
    flags: &[OsString],
) -> Result<Vec<OsString>> {
    let given = effort.into();
    let Some(effort) = given.filter(|effort| CLAUDE_EFFORTS.contains(effort)) else {
        return Err(refuse(
            format!(
                "functional.effort {} is not one of {}",
                given.map_or("None".to_owned(), py_repr_str),
                CLAUDE_EFFORTS.join(", ")
            ),
            vec![
                ("check", string("effort")),
                ("entry", given.map_or(Value::None, string)),
            ],
        ));
    };
    if !is_model_id(model) {
        return Err(refuse(
            format!(
                "the functional tester's model {} is not a full Claude model id",
                py_repr_str(model)
            ),
            vec![("check", string("model")), ("entry", string(model))],
        ));
    }
    let mut argv = vec![py_normalize(binary).into_os_string()];
    argv.extend(ISOLATION.map(OsString::from));
    let own = [
        "--disable-slash-commands",
        "--model",
        model,
        "--effort",
        effort,
    ];
    argv.extend(own.map(OsString::from));
    argv.extend_from_slice(flags);
    Ok(argv)
}

/// Refuses a command line that is not exactly the one of [`functional_argv`], and names the first
/// element that differs.
pub fn check_functional_argv(
    command: &[OsString],
    model: &str,
    effort: &str,
    flags: &[OsString],
) -> Result<()> {
    compare_argv(command, "functional", |binary| {
        functional_argv(binary, model, effort, flags)
    })
}

/// Refuses settings on disk that are not exactly the ones that the sandbox derives, or that let the
/// tester write outside of the sandbox or below a denied path.
pub fn check_functional_settings(sandbox: &Sandbox) -> functional_review::Result<()> {
    check_settings(sandbox, || sandbox.settings())
}

fn settings_refusal(
    message: String,
    fact: Option<(&str, Value)>,
) -> functional_review::ReviewError {
    let facts = std::iter::once(("check", string("settings"))).chain(fact);
    refuse(message, facts.collect()).into()
}

fn item<'a>(value: &'a Value, key: &str) -> Result<&'a Value, WorkflowError> {
    let missing = || WorkflowError::builtin("KeyError", py_repr_str(key));
    value.get(key).ok_or_else(missing)
}

/// `derive` gives the settings that must be there.
pub(crate) fn check_settings(
    sandbox: &Sandbox,
    derive: impl FnOnce() -> functional_review::Result<Value>,
) -> functional_review::Result<()> {
    let path = sandbox.settings_path();
    let source = || Some(("source", string(path_text(&path))));
    let unreadable = |problem: &str| {
        let message = format!("the tester's settings file cannot be read: {problem}");
        settings_refusal(message, source())
    };
    let text = read_text(&path).map_err(|e| match e {
        ReadTextFail::Os(e) => unreadable(e.exception(&path).message()),
        ReadTextFail::Decode(e) => unreadable(&e.to_string()),
    })?;
    let on_disk = match loads(&text) {
        Ok(value) => Some(value),
        // No derived settings look like that.
        Err(LoadsError::OutOfDomain(_)) => None,
        Err(e) => return Err(unreadable(&e.to_string())),
    };
    let wanted = derive()?;
    let Some(on_disk) = on_disk.filter(|on_disk| *on_disk == wanted) else {
        let message = "the tester's settings file is not the one the sandbox derives".to_owned();
        return Err(settings_refusal(message, source()));
    };
    let filesystem = item(item(&on_disk, "sandbox")?, "filesystem")?;
    let paths = |key: &str| match item(filesystem, key)? {
        Value::List(items) => {
            let texts = items.iter().map(|item| match item {
                Value::Str(text) => Ok(OsString::from(text)),
                other => Err(not_a_path(other)),
            });
            texts.collect::<Result<Vec<_>, _>>()
        }
        other => Err(not_a_path(other)),
    };
    let allow_write = paths("allowWrite")?;
    let base = py_realpath(&sandbox.base)?;
    let scratch = py_normalize(&sandbox.tmp);
    for root in &allow_write {
        // The scratch folder is the one place outside.
        if py_normalize(Path::new(root)).as_os_str() == scratch.as_os_str() {
            continue;
        }
        if relative_to(&py_realpath(Path::new(root))?, &base).is_none() {
            let root = root.to_string_lossy();
            let message = format!("the tester may write {root}, which is outside its sandbox");
            return Err(settings_refusal(message, Some(("entry", string(root)))));
        }
    }
    let filesystem = Filesystem {
        allow_write,
        deny_write: paths("denyWrite")?,
        deny_read: match filesystem.get("denyRead") {
            None => Vec::new(),
            Some(_) => paths("denyRead")?,
        },
    };
    if let Err(error) = assert_writes_not_below_denies(&filesystem) {
        if !error.is_a("ValueError") {
            return Err(error.into());
        }
        let problem = error.message();
        let message = format!("the tester's settings break the layout invariant: {problem}");
        return Err(settings_refusal(message, None));
    }
    let clone = sandbox.clone_dir();
    let git = py_join(&clone, Path::new(".git"));
    let denied = [clone, git].map(|path| py_normalize(&path).into_os_string());
    if filesystem.deny_write != denied {
        let message = "the tester's deny list is not the clone root and its .git".to_owned();
        return Err(settings_refusal(message, None));
    }
    if sandbox.read_denies()? != filesystem.deny_read {
        let message =
            "the tester's read deny list is not the credential and account entries".to_owned();
        return Err(settings_refusal(message, None));
    }
    Ok(())
}

fn not_a_path(value: &Value) -> WorkflowError {
    let class = value.type_name();
    WorkflowError::builtin("TypeError", format!("expected a path, not {class}"))
}

/// The absolute path of a `file://` URL. The host is left out, whatever it is, as Git does. A URL
/// without an absolute path is an `OSError`.
pub fn file_url_path(url: &str) -> Result<PathBuf, WorkflowError> {
    let rest: String = url.chars().skip("file://".len()).collect();
    let rest = unquote(&rest);
    let refused = |what: &str| {
        let message = format!("the origin {url} names {what}");
        Err(WorkflowError::builtin("OSError", message))
    };
    if rest.contains('\0') {
        return refused("a path with a NUL byte");
    }
    match rest.find('/') {
        None => refused("no absolute path"),
        Some(slash) => Ok(py_normalize(Path::new(&rest[slash..]))),
    }
}

/// The transcripts below `home/projects`, relative to `home`: each is of a real nested `claude`,
/// as the tester itself keeps none.
pub fn sessions_in(home: &Path) -> Vec<PathBuf> {
    let projects = Path::new("projects");
    let below = py_rglob_star(&py_join(home, projects)).into_iter();
    let is_transcript = |path: &PathBuf| {
        let name = path.file_name().unwrap_or(OsStr::new(""));
        name.as_bytes().ends_with(b".jsonl")
    };
    let mut found: Vec<PathBuf> = below
        .filter(is_transcript)
        .map(|path| py_join(projects, &path))
        .collect();
    found.sort_by_cached_key(|path| str_units(path.as_os_str().as_bytes()));
    found
}
