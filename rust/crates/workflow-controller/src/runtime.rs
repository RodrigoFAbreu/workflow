//! Port of `controller/runtime.py`: the Controller's runtime root, its atomic file writes and the
//! containment guard.
//!
//! Every write follows one order, and the order is the protection:
//!
//! 1. serialise the content, so a value that cannot be written touches nothing;
//! 2. check containment on the *resolved* path ([`assert_contained`]);
//! 3. resolve the path once more and use only that result, so a symlink inside the root is
//!    followed by the check and not by the system call;
//! 4. make the parent directories;
//! 5. create a temporary file with `O_EXCL` beside the target, write, `fsync`, then rename or
//!    link it into place; the temporary name is removed on every path out.
//!
//! The functions that must not follow a link at all skip step 3 and open with `O_NOFOLLOW`; what
//! they check, they check on the open descriptor. All of this is by path, as in Python.

use std::ffi::{OsStr, OsString};
use std::fs::{DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use workflow_core::entropy;
use workflow_core::errors::WorkflowError;
use workflow_core::git::{subprocess_run, GitEnv, GitError, SubprocessCall};
use workflow_core::pyfmt::conv::refuse_nul_path;
use workflow_core::pyfmt::os::{
    is_not_found, mkdir_parents_exist_ok, mkdir_plain, oserror, path_text, py_is_dir,
    py_is_symlink, py_join, py_normalize, py_parent, py_realpath, read_bytes, str_units,
    unlink_missing_ok, O_NOFOLLOW,
};
use workflow_core::pyfmt::{py_repr_code_points, py_repr_str};
use workflow_core::sys_access::{effective_user_id, group_of, interrupt_flag};

use crate::errors::{ControllerError, ErrorKind};
use crate::gitrepo::subprocess::HostGit;
use crate::gitrepo::GitRepoError;
use crate::value::{dumps_with, loads_bytes, DumpOptions, LoadsBytesError, Value};

/// Precedence ladder rows, named so evidence can report which one fired.
pub const LADDER_RUNTIME_DIR: i64 = 1;
pub const LADDER_ENV_HOME: i64 = 2;
pub const LADDER_ORIGIN_CHECKOUT: i64 = 3;
pub const LADDER_XDG_STATE: i64 = 4;

const ENV_HOME: &str = "WORKFLOW_CONTROLLER_HOME";

/// `identity.RUNTIME_KIND_SOURCE`.
const RUNTIME_KIND_SOURCE: &str = "source";

const EINVAL: i32 = 22;

// ---------------------------------------------------------------------------
// What a function of this module or of `lock` raises.
// ---------------------------------------------------------------------------

/// A raised Python exception: a named refusal, or anything else.
#[derive(Clone, Debug)]
pub enum Raised {
    Refusal(ControllerError),
    /// `OSError` and its subclasses, `ValueError`, `TypeError`, `JSONDecodeError`, ...
    Exception(WorkflowError),
}

impl Raised {
    /// `type(exc).__name__`.
    pub fn class_name(&self) -> &'static str {
        match self {
            Raised::Refusal(e) => e.kind.class_name(),
            Raised::Exception(e) => e.class(),
        }
    }

    /// `isinstance(exc, <builtin class>)`, for `except OSError` and the like.
    pub fn is_a(&self, class: &str) -> bool {
        matches!(self, Raised::Exception(e) if e.is_a(class))
    }
}

impl std::fmt::Display for Raised {
    /// `str(exc)`.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Raised::Refusal(e) => e.fmt(f),
            Raised::Exception(e) => f.write_str(e.message()),
        }
    }
}

impl std::error::Error for Raised {}

impl From<ControllerError> for Raised {
    fn from(e: ControllerError) -> Self {
        Raised::Refusal(e)
    }
}

impl From<Raised> for GitRepoError {
    fn from(e: Raised) -> Self {
        match e {
            Raised::Refusal(e) => e.into(),
            Raised::Exception(e) => e.into(),
        }
    }
}

impl From<WorkflowError> for Raised {
    fn from(e: WorkflowError) -> Self {
        Raised::Exception(e)
    }
}

type Result<T, E = Raised> = std::result::Result<T, E>;

fn text(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

pub(crate) fn evidence(items: Vec<(&str, Value)>) -> Vec<(String, Value)> {
    items
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

/// `str(value)` of a `str | os.PathLike` argument: as given, not normalised.
pub(crate) fn raw_text(path: &Path) -> String {
    path.to_str()
        .map_or_else(|| path_text(path), ToOwned::to_owned)
}

/// The `OSError` of a call that names one path.
fn at(path: &Path) -> impl Fn(io::Error) -> WorkflowError + '_ {
    move |e| oserror(&e, Some(path), None)
}

/// The `OSError` of a call on a descriptor, which names no path.
fn on_fd(e: io::Error) -> WorkflowError {
    oserror(&e, None, None)
}

fn value_error(message: &str) -> WorkflowError {
    WorkflowError::builtin("ValueError", message)
}

/// `os.open`. The standard library adds `O_CLOEXEC`, as Python does.
fn os_open(options: &OpenOptions, path: &Path) -> Result<File, WorkflowError> {
    refuse_nul_path(path, Some("open"))?;
    options.open(path).map_err(at(path))
}

/// `Path.name`, as bytes.
pub(crate) fn name_of(path: &Path) -> OsString {
    let path = py_normalize(path);
    let bytes = path.as_os_str().as_bytes();
    let name = bytes.rsplit(|b| *b == b'/').next().unwrap_or_default();
    OsStr::from_bytes(if bytes == b"." { b"" } else { name }).to_owned()
}

/// `secrets.token_hex(8)`.
fn token_hex_8() -> Result<String, WorkflowError> {
    FIXED_TOKEN
        .with(|t| t.borrow().clone())
        .map_or_else(|| random_hex(8), Ok)
}

/// Whether an id from a record or a command line may name a file or a folder: one component of a path, and
/// no way out of the folder that it is looked for in.
pub fn plain_name(name: impl AsRef<OsStr>) -> bool {
    let name = name.as_ref().as_bytes();
    !["".as_bytes(), b".", b".."].contains(&name) && !name.iter().any(|b| matches!(b, b'/' | 0))
}

/// `secrets.token_hex(bytes)`.
pub fn random_hex(bytes: usize) -> Result<String, WorkflowError> {
    let mut raw = vec![0u8; bytes];
    entropy::random_bytes(&mut raw).map_err(|error| oserror(&error, None, None))?;
    Ok(raw.iter().map(|b| format!("{b:02x}")).collect())
}

thread_local! {
    /// Only the parity shim sets it, so that error texts and an occupied temporary name can be
    /// compared. `O_EXCL` keeps a name that someone guessed from being used.
    static FIXED_TOKEN: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn fix_token(token: &str) {
    FIXED_TOKEN.with(|t| *t.borrow_mut() = Some(token.to_owned()));
}

/// Whether `pgid` may be handed to `killpg` with a signal. Group 1 stands for every process of the
/// user, group 0 is the caller's own, and a negative id is not a group; so only an integer above 1
/// that is not this process's own group is a worker group.
pub fn signalable_group(pgid: &Value) -> bool {
    let Value::Int(digits) = pgid else {
        return false; // `bool` is a variant of its own
    };
    let above_one = !digits.starts_with('-') && digits != "0" && digits != "1";
    above_one && group_of(0).is_ok_and(|own| own.to_string() != *digits)
}

/// Whether `path` is inside a Git working tree, by asking Git.
fn is_git_repository(path: &Path) -> Result<bool> {
    match git(&py_normalize(path), "--git-dir") {
        Ok(done) => Ok(done.returncode == 0),
        Err(GitError::Spawn(_)) => Ok(false),
        Err(e) => Err(git_exception(&e).into()),
    }
}

/// `subprocess.run(["git", "-C", str(path), "rev-parse", what], capture_output=True, text=True)`.
pub(crate) fn git(path: &Path, what: &str) -> Result<workflow_core::git::Completed, GitError> {
    let argv = ["git", "-C", &raw_text(path), "rev-parse", what]
        .map(ToOwned::to_owned)
        .to_vec();
    let call = SubprocessCall {
        argv,
        cwd: None,
        env: GitEnv::Inherit,
        input: None,
        text: true,
        check: false,
        timeout: None,
    };
    subprocess_run(&HostGit::default(), &call)
}

/// What `subprocess.run` raises and no caller here catches: output that is not UTF-8, or a NUL in
/// an argument.
pub(crate) fn git_exception(e: &GitError) -> WorkflowError {
    WorkflowError::builtin(e.class_name(), e.to_string())
}

/// `os.path.expanduser` of a first component that starts with `~`; `None` when there is no such
/// user or home.
///
/// A named user is looked up in `/etc/passwd` only. Python asks the C library, which also knows
/// users of a directory service.
fn expanduser_component(component: &[u8]) -> Result<Option<Vec<u8>>, WorkflowError> {
    let home = match &component[1..] {
        // `HOME` first even when it is empty; then the password entry of the real user, which the
        // standard library reads with `getpwuid_r`, as Python does.
        [] => std::env::var_os("HOME").or_else(|| std::env::home_dir().map(Into::into)),
        user if user.contains(&0) => return Err(value_error("embedded null byte")),
        user => std::fs::read("/etc/passwd").ok().and_then(|passwd| {
            passwd.split(|b| *b == b'\n').find_map(|line| {
                let fields: Vec<&[u8]> = line.split(|b| *b == b':').collect();
                (fields.len() == 7 && fields[0] == user)
                    .then(|| OsString::from_vec(fields[5].to_vec()))
            })
        }),
    };
    Ok(home.map(|home| {
        let mut home = home.into_vec();
        while home.last() == Some(&b'/') {
            home.pop();
        }
        if home.is_empty() {
            home.push(b'/');
        }
        home
    }))
}

/// `os.path.expanduser`: the text as it is when there is no such user or home.
pub(crate) fn expanduser_text(path: &[u8]) -> Result<Vec<u8>, WorkflowError> {
    if path.first() != Some(&b'~') {
        return Ok(path.to_vec());
    }
    let end = path.iter().position(|b| *b == b'/').unwrap_or(path.len());
    let (user, rest) = path.split_at(end);
    Ok(match expanduser_component(user)? {
        None => path.to_vec(),
        Some(home) if home == b"/" && !rest.is_empty() => rest.to_vec(),
        Some(home) => [&home, rest].concat(),
    })
}

fn no_home() -> WorkflowError {
    WorkflowError::builtin("RuntimeError", "Could not determine home directory.")
}

/// `Path(path).expanduser()`.
pub(crate) fn expanduser(path: &Path) -> Result<PathBuf, WorkflowError> {
    let path = py_normalize(path);
    let bytes = path.as_os_str().as_bytes();
    if bytes.first() != Some(&b'~') {
        return Ok(path);
    }
    let end = bytes.iter().position(|b| *b == b'/').unwrap_or(bytes.len());
    match expanduser_component(&bytes[..end])? {
        Some(home) if home.first() != Some(&b'~') => {
            let rest = bytes[end..].strip_prefix(b"/").unwrap_or_default();
            Ok(py_join(
                Path::new(OsStr::from_bytes(&home)),
                Path::new(OsStr::from_bytes(rest)),
            ))
        }
        _ => Err(no_home()),
    }
}

/// `Path.home()`.
pub(crate) fn home() -> Result<PathBuf, WorkflowError> {
    match expanduser_component(b"~")? {
        Some(home) if home != b"~" => Ok(py_normalize(Path::new(OsStr::from_bytes(&home)))),
        _ => Err(no_home()),
    }
}

/// Resolve the runtime root: the explicit directory, then `WORKFLOW_CONTROLLER_HOME`, then
/// `<origin checkout>/.controller` (a `"source"` runtime only), then the XDG state directory.
/// Returns the resolved path and the ladder row that gave it.
///
/// `env` replaces the process environment for the two variables the ladder reads; `~` always uses
/// the real one.
pub fn resolve_runtime_root(
    runtime_dir: Option<&Path>,
    origin_source_root: &Path,
    runtime_kind: &str,
    env: Option<&std::collections::BTreeMap<OsString, OsString>>,
) -> Result<(PathBuf, i64)> {
    let get = |name: &str| {
        match env {
            Some(env) => env.get(OsStr::new(name)).cloned(),
            None => std::env::var_os(name),
        }
        .filter(|value| !value.is_empty())
    };
    if let Some(dir) = runtime_dir {
        return Ok((py_realpath(&expanduser(dir)?)?, LADDER_RUNTIME_DIR));
    }
    if let Some(home) = get(ENV_HOME) {
        return Ok((
            py_realpath(&expanduser(Path::new(&home))?)?,
            LADDER_ENV_HOME,
        ));
    }
    if runtime_kind == RUNTIME_KIND_SOURCE && is_git_repository(origin_source_root)? {
        let root = py_join(origin_source_root, Path::new(".controller"));
        return Ok((py_realpath(&root)?, LADDER_ORIGIN_CHECKOUT));
    }
    let base = match get("XDG_STATE_HOME") {
        Some(xdg_state) => expanduser(Path::new(&xdg_state))?,
        None => py_join(&home()?, Path::new(".local/state")),
    };
    let root = py_join(&base, Path::new("workflow-controller"));
    Ok((py_realpath(&root)?, LADDER_XDG_STATE))
}

/// Create `root` if it does not exist and confirm that it is writable: an `OSError` becomes the
/// named refusal.
pub fn ensure_runtime_root(root: &Path, ladder_row: i64) -> Result<PathBuf> {
    let root = py_normalize(root);
    let prove = || -> Result<(), WorkflowError> {
        mkdir_parents_exist_ok(&root)?;
        let probe = py_join(
            &root,
            Path::new(&format!(".write-probe-{}", token_hex_8()?)),
        );
        workflow_core::pyfmt::os::write_bytes(&probe, b"")?;
        std::fs::remove_file(&probe).map_err(at(&probe))
    };
    match prove() {
        Ok(()) => Ok(root),
        Err(e) if e.is_a("OSError") => {
            let shown = path_text(&root);
            Err(ControllerError::new(
                ErrorKind::RuntimeRootUnwritableError,
                format!(
                    "the runtime root at {shown} (ladder row {ladder_row}) cannot be created or \
                     written: {}",
                    e.message()
                ),
            )
            .with_evidence(evidence(vec![
                ("path", text(shown)),
                ("ladder_row", Value::int(ladder_row)),
                ("os_error", text(e.message())),
            ]))
            .into())
        }
        Err(e) => Err(e.into()),
    }
}

/// Refuse a `path` that, with every symlink resolved, is not inside the resolved `root`. So is a
/// path with a NUL: Python catches the `ValueError` of its `resolve()` with that of `relative_to`.
pub fn assert_contained(root: &Path, path: &Path) -> Result<()> {
    let root = py_realpath(root)?;
    // Both sides are absolute and free of `.`, `..` and `//`, so this compares whole components.
    match py_realpath(path) {
        Ok(path) if path.starts_with(&root) => return Ok(()),
        Err(e) if !e.is_a("ValueError") => return Err(e.into()),
        _ => {}
    }
    let (path, root) = (path_text(path), path_text(&root));
    Err(ControllerError::new(
        ErrorKind::RuntimeContainmentError,
        format!("refusing to write {path} -- it is outside the permitted root {root}"),
    )
    .with_evidence(evidence(vec![("path", text(path)), ("root", text(root))]))
    .into())
}

/// Steps 2 to 4 of the module's order: check, resolve, make the parents.
fn contained_target(root: &Path, rel_path: &Path) -> Result<PathBuf> {
    let full_path = py_join(root, rel_path);
    assert_contained(root, &full_path)?;
    let full_path = py_realpath(&full_path)?;
    mkdir_parents_exist_ok(&py_parent(&full_path))?;
    Ok(full_path)
}

/// Step 5: a temporary file beside `target` with `data` in it, then `commit(temporary name)`.
/// Python's `finally`: the temporary name is unlinked whatever happened after the open, and an
/// error of that unlink replaces the earlier one.
fn through_temporary(
    target: &Path,
    data: &[u8],
    mode: u32,
    flags: i32,
    commit: impl FnOnce(&Path) -> Result<(), WorkflowError>,
) -> Result<(), WorkflowError> {
    let mut name = OsString::from(".");
    name.push(name_of(target));
    name.push(format!(".{}.tmp", token_hex_8()?));
    let tmp_path = py_join(&py_parent(target), Path::new(&name));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(mode); // O_WRONLY | O_CREAT | O_EXCL
    options.custom_flags(flags);
    let file = os_open(&options, &tmp_path)?;
    let done = write_and_sync(file, data).and_then(|()| commit(&tmp_path));
    unlink_missing_ok(&tmp_path)?;
    done
}

/// Write, flush, `fsync`, close.
fn write_and_sync(mut file: File, data: &[u8]) -> Result<(), WorkflowError> {
    file.write_all(data)
        .and_then(|()| file.sync_all())
        .map_err(on_fd)
}

/// `os.replace`.
fn replace(src: &Path, dst: &Path) -> Result<(), WorkflowError> {
    std::fs::rename(src, dst).map_err(|e| oserror(&e, Some(src), Some(dst)))
}

/// `os.chmod`, which follows a symlink.
pub(crate) fn chmod(path: &Path, mode: u32) -> Result<(), WorkflowError> {
    std::fs::set_permissions(path, Permissions::from_mode(mode)).map_err(at(path))
}

/// `json.dumps(obj, indent=2, sort_keys=True).encode("utf-8") + b"\n"`.
pub(crate) fn canonical_json(obj: &Value) -> Result<Vec<u8>, WorkflowError> {
    let mut data = dumps_with(obj, &DumpOptions::INDENT2_SORTED)?.into_bytes();
    data.push(b'\n');
    Ok(data)
}

/// The write that [`write_json`], [`write_bytes`] and [`write_private_bytes`] share. An
/// interruption never leaves a half-written record.
fn atomic_write(runtime_root: &Path, rel_path: &Path, data: &[u8], mode: u32) -> Result<PathBuf> {
    let full_path = contained_target(runtime_root, rel_path)?;
    through_temporary(&full_path, data, mode, 0, |tmp| replace(tmp, &full_path))?;
    Ok(full_path)
}

/// Atomically write `obj` as canonical JSON to `<runtime_root>/<rel_path>`; returns the resolved
/// path.
pub fn write_json(runtime_root: &Path, rel_path: impl AsRef<Path>, obj: &Value) -> Result<PathBuf> {
    let data = canonical_json(obj)?;
    atomic_write(runtime_root, rel_path.as_ref(), &data, 0o644)
}

/// Atomically write raw `data` to `<runtime_root>/<rel_path>`, as [`write_json`] does.
pub fn write_bytes(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    data: &[u8],
) -> Result<PathBuf> {
    atomic_write(runtime_root, rel_path.as_ref(), data, 0o644)
}

/// Contained, then opened for reading with `O_NOFOLLOW`: a symlink as the last component is
/// refused by the open itself. The mode is then set on that descriptor.
fn open_contained_nofollow(runtime_root: &Path, rel_path: &Path) -> Result<(PathBuf, File)> {
    let full_path = py_join(runtime_root, rel_path);
    assert_contained(runtime_root, &full_path)?;
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(O_NOFOLLOW);
    let file = os_open(&options, &full_path)?;
    Ok((full_path, file))
}

/// `os.fchmod`.
fn fchmod(file: &File, mode: u32) -> Result<(), WorkflowError> {
    file.set_permissions(Permissions::from_mode(mode))
        .map_err(on_fd)
}

/// Set `<runtime_root>/<rel_path>` to mode `0o600`. Python's text says "a regular file", but only
/// a symlink is refused: a directory gets the mode too.
pub fn restrict_to_owner(runtime_root: &Path, rel_path: impl AsRef<Path>) -> Result<PathBuf> {
    let (full_path, file) = open_contained_nofollow(runtime_root, rel_path.as_ref())?;
    fchmod(&file, 0o600)?;
    Ok(full_path)
}

/// Set the regular file `<runtime_root>/<rel_path>` to mode `0o700`.
pub fn make_executable(runtime_root: &Path, rel_path: impl AsRef<Path>) -> Result<PathBuf> {
    let (full_path, file) = open_contained_nofollow(runtime_root, rel_path.as_ref())?;
    if !file.metadata().map_err(on_fd)?.is_file() {
        // `OSError(errno.EINVAL, "not a regular file", str(full_path))`
        return Err(WorkflowError::builtin(
            "OSError",
            format!(
                "[Errno {EINVAL}] not a regular file: {}",
                py_repr_str(&path_text(&full_path))
            ),
        )
        .into());
    }
    fchmod(&file, 0o700)?;
    Ok(full_path)
}

/// Create `<runtime_root>/<rel_path>` holding `obj` as canonical JSON; an existing file is a
/// `FileExistsError` and stays as it is. The finished temporary file is hard-linked onto the
/// target, because a link never replaces a name.
pub fn create_json(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    obj: &Value,
) -> Result<PathBuf> {
    let data = canonical_json(obj)?;
    let full_path = contained_target(runtime_root, rel_path.as_ref())?;
    through_temporary(&full_path, &data, 0o644, 0, |tmp| {
        workflow_core::state_io::link(tmp, &full_path)
    })?;
    Ok(full_path)
}

/// Rename `<runtime_root>/<src_rel>` to `<runtime_root>/<dst_rel>` without ever replacing an
/// existing destination: that is a `FileExistsError`, and nothing changes.
///
/// It is a hard link followed by removing the source, so an interruption between the two leaves
/// both names on the same bytes. The link follows a symlink source, as Python's does.
pub fn rename_exclusive(
    runtime_root: &Path,
    src_rel: impl AsRef<Path>,
    dst_rel: impl AsRef<Path>,
) -> Result<PathBuf> {
    let src = py_join(runtime_root, src_rel.as_ref());
    let dst = py_join(runtime_root, dst_rel.as_ref());
    assert_contained(runtime_root, &src)?;
    assert_contained(runtime_root, &dst)?;
    let (src, dst) = (py_realpath(&src)?, py_realpath(&dst)?);
    mkdir_parents_exist_ok(&py_parent(&dst))?;
    workflow_core::state_io::link(&src, &dst)?;
    std::fs::remove_file(&src).map_err(at(&src))?;
    Ok(dst)
}

/// Remove `<runtime_root>/<rel_path>`. A symlink is resolved first, so its target is removed.
pub fn remove_file(runtime_root: &Path, rel_path: impl AsRef<Path>) -> Result<()> {
    let full_path = py_join(runtime_root, rel_path.as_ref());
    assert_contained(runtime_root, &full_path)?;
    let full_path = py_realpath(&full_path)?;
    std::fs::remove_file(&full_path).map_err(at(&full_path))?;
    Ok(())
}

/// Create `<runtime_root>/<rel_path>` empty with mode `0o600` and return its resolved path. An
/// existing file is a `FileExistsError`, so two jobs never share a log.
pub fn create_log_file(runtime_root: &Path, rel_path: impl AsRef<Path>) -> Result<PathBuf> {
    let full_path = contained_target(runtime_root, rel_path.as_ref())?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    os_open(&options, &full_path)?;
    Ok(full_path)
}

/// Write `data` into the log file that [`create_log_file`] made and return its resolved path. The
/// file must exist, is never followed through a symlink and keeps its mode.
pub fn fill_log_file(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    data: &[u8],
) -> Result<PathBuf> {
    let full_path = py_join(runtime_root, rel_path.as_ref());
    assert_contained(runtime_root, &full_path)?;
    let mut options = OpenOptions::new();
    options.write(true).truncate(true).custom_flags(O_NOFOLLOW);
    write_and_sync(os_open(&options, &full_path)?, data)?;
    Ok(py_realpath(&full_path)?)
}

/// Open `<root>/<rel_path>` for an `flock`, creating it with mode `0o600` when absent. The
/// descriptor is `O_CLOEXEC`, so a lock taken on it dies with this process, or when the returned
/// file is dropped.
pub fn open_lock_file(root: &Path, rel_path: impl AsRef<Path>) -> Result<File> {
    let full_path = contained_target(root, rel_path.as_ref())?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).mode(0o600);
    Ok(os_open(&options, &full_path)?)
}

/// Append `obj` as one JSON line to `<runtime_root>/<rel_path>`: one `write` and no `fsync`. As in
/// Python, a short write is not noticed.
pub fn append_jsonl(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    obj: &Value,
) -> Result<PathBuf> {
    let mut data = dumps_with(obj, &DumpOptions::SORTED)?.into_bytes();
    data.push(b'\n');
    let full_path = contained_target(runtime_root, rel_path.as_ref())?;
    let mut options = OpenOptions::new();
    options.append(true).create(true).mode(0o600);
    let mut file = os_open(&options, &full_path)?;
    loop {
        match file.write(&data) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(on_fd(e).into()),
            Ok(_) => return Ok(full_path),
        }
    }
}

/// The one-warning-per-process latch that [`best_effort`] sets.
static BEST_EFFORT_WARNED: AtomicBool = AtomicBool::new(false);

/// Whether `written` succeeded. The first failure in this process is reported on stderr, and a
/// failure of that report is ignored.
fn best_effort(runtime_root: &Path, rel_path: &Path, written: Result<PathBuf>) -> bool {
    let Err(e) = written else {
        return true;
    };
    if !BEST_EFFORT_WARNED.swap(true, Ordering::Relaxed) {
        let path = path_text(&py_join(runtime_root, rel_path));
        let line = format!("workflow-controller: warning: could not write {path}: {e}\n");
        let _ = crate::console::Stderr.write_all(line.as_bytes());
    }
    false
}

/// [`append_jsonl`], best-effort: whether the line was written.
pub fn append_jsonl_best_effort(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    obj: &Value,
) -> bool {
    let rel_path = rel_path.as_ref();
    best_effort(
        runtime_root,
        rel_path,
        append_jsonl(runtime_root, rel_path, obj),
    )
}

/// [`write_json`], best-effort: whether the record was written.
pub fn write_json_best_effort(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    obj: &Value,
) -> bool {
    let rel_path = rel_path.as_ref();
    best_effort(
        runtime_root,
        rel_path,
        write_json(runtime_root, rel_path, obj),
    )
}

/// Read and parse a JSON file; `None` when it does not exist. Corrupt content is an error.
pub fn read_json(path: &Path) -> Result<Option<Value>> {
    let Some(raw) = read_bytes_if_present(path)? else {
        return Ok(None);
    };
    match loads_bytes(&raw) {
        Ok(value) => Ok(Some(value)),
        Err(error) => Err(loads_exception(&error).into()),
    }
}

/// The exception of `json.loads` of bytes.
pub(crate) fn loads_exception(error: &LoadsBytesError) -> WorkflowError {
    match error {
        LoadsBytesError::Loads(e) => WorkflowError::from_loads_error(e),
        LoadsBytesError::Unicode(e) => WorkflowError::builtin("UnicodeDecodeError", e.to_string()),
        LoadsBytesError::Codec(e) => WorkflowError::builtin("UnicodeDecodeError", e.to_string()),
    }
}

/// `Path.read_bytes()`, `None` on `FileNotFoundError`.
fn read_bytes_if_present(path: &Path) -> Result<Option<Vec<u8>>> {
    let path = py_normalize(path);
    match read_bytes(&path) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if is_not_found(&e.err) => Ok(None),
        Err(e) => Err(e.exception(&path).into()),
    }
}

/// The shared usage record's lock file: it guards `usage.json`.
pub const USAGE_LOCK_NAME: &str = "usage.lock";

/// A held exclusive `flock`. Dropping it closes the descriptor, which releases the lock.
#[derive(Debug)]
#[must_use = "the lock is released when this is dropped"]
pub struct HeldLock {
    path: PathBuf,
    _file: File,
}

impl HeldLock {
    /// What Python's `with ... as path` yields: the lock file for [`usage_lock`] and
    /// [`builds_lock`], the settings file for [`settings_lock`].
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// `fcntl.flock(fd, LOCK_EX)`: it excludes a Python Controller too. A Ctrl-C ends the wait of the
    /// main thread with Python's exception for it. The attempts are repeated, because a signal that
    /// comes just before a call that blocks would not end that call.
    fn take(file: File, path: PathBuf) -> Result<Self> {
        let is_main = thread::current().name() == Some("main");
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(HeldLock { path, _file: file }),
                Err(TryLockError::Error(e)) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(TryLockError::Error(e)) => return Err(on_fd(e).into()),
                Err(TryLockError::WouldBlock) => {
                    if is_main && interrupt_flag().swap(false, Ordering::SeqCst) {
                        return Err(WorkflowError::builtin("KeyboardInterrupt", "").into());
                    }
                    thread::sleep(LOCK_PAUSE);
                }
            }
        }
    }
}

/// The pause between two attempts for a lock.
const LOCK_PAUSE: Duration = Duration::from_millis(20);

/// Hold the lock of the shared usage record for a whole read-modify-write.
pub fn usage_lock(runtime_root: &Path) -> Result<HeldLock> {
    let file = open_lock_file(runtime_root, USAGE_LOCK_NAME)?;
    HeldLock::take(file, py_join(runtime_root, Path::new(USAGE_LOCK_NAME)))
}

// ---------------------------------------------------------------------------
// The user settings file. It lives outside the runtime root, so its functions are contained
// against its own directory.
// ---------------------------------------------------------------------------

/// `settings.json` is locked through `settings.json.lock` beside it.
pub const SETTINGS_LOCK_SUFFIX: &str = ".lock";

/// The file a settings path names, with symlinks resolved: the lock, the read and the write all
/// act on it, so two spellings of one file share one lock.
pub fn settings_target(path: &Path) -> Result<PathBuf> {
    Ok(py_realpath(&expanduser(path)?)?)
}

/// Hold the settings file's lock for a whole read-modify-write. The guard's path is the resolved
/// settings file.
pub fn settings_lock(path: &Path) -> Result<HeldLock> {
    let target = settings_target(path)?;
    let parent = py_parent(&target);
    mkdir_parents_exist_ok(&parent)?;
    let mut lock_name = name_of(&target);
    lock_name.push(SETTINGS_LOCK_SUFFIX);
    let file = open_lock_file(&parent, &lock_name)?;
    HeldLock::take(file, target)
}

/// The settings file's bytes, or `None` when it does not exist.
pub fn read_settings_bytes(path: &Path) -> Result<Option<Vec<u8>>> {
    read_bytes_if_present(&settings_target(path)?)
}

/// Write `obj` to the settings file as canonical JSON, atomically. The caller holds
/// [`settings_lock`].
pub fn write_settings_atomically(path: &Path, obj: &Value) -> Result<PathBuf> {
    let target = settings_target(path)?;
    write_json(&py_parent(&target), name_of(&target), obj)
}

// ---------------------------------------------------------------------------
// The review harness's tree, home and credential functions.
// ---------------------------------------------------------------------------

/// Copy the directory `src` to `<root>/<dst_rel>`. `skip(rel, is_dir)` gets each entry's path
/// below `src` and drops it, a directory with its whole subtree. Regular files and directories
/// keep their permission bits, symlinks are copied as links, and anything else is left out.
pub fn copy_tree(
    root: &Path,
    src: &Path,
    dst_rel: impl AsRef<Path>,
    skip: &mut dyn FnMut(&OsStr, bool) -> bool,
) -> Result<PathBuf> {
    let dst = py_join(root, dst_rel.as_ref());
    assert_contained(root, &dst)?;
    let dst = py_realpath(&dst)?;
    mkdir_parents_exist_ok(&dst)?;
    copy_directory(&py_normalize(src), OsStr::new(""), &dst, skip)?;
    Ok(dst)
}

/// `repr` of a path or another text of the system, as given.
pub(crate) fn path_repr(path: impl AsRef<OsStr>) -> String {
    py_repr_code_points(&str_units(path.as_ref().as_bytes()))
}

/// `os.scandir`: names and entry types. The directory is closed before anything is done with them.
pub(crate) fn scandir(
    directory: &Path,
) -> Result<Vec<(OsString, std::fs::FileType)>, WorkflowError> {
    refuse_nul_path(directory, Some("scandir"))?;
    std::fs::read_dir(directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.and_then(|e| Ok((e.file_name(), e.file_type()?))))
                .collect()
        })
        .map_err(at(directory))
}

fn copy_directory(
    directory: &Path,
    rel: &OsStr,
    dst: &Path,
    skip: &mut dyn FnMut(&OsStr, bool) -> bool,
) -> Result<(), WorkflowError> {
    let mut listing = scandir(directory)?;
    listing.sort_by_cached_key(|(name, _)| str_units(name.as_bytes()));
    for (name, kind) in listing {
        let mut child_rel = rel.to_owned();
        if !rel.is_empty() {
            child_rel.push("/");
        }
        child_rel.push(&name);
        if skip(&child_rel, kind.is_dir()) {
            continue;
        }
        let entry = py_join(directory, Path::new(&name));
        let target = py_join(dst, Path::new(&child_rel));
        // `entry.stat(follow_symlinks=False).st_mode & 0o7777`, read after the copy, as there.
        let copy_mode = || {
            let info = std::fs::symlink_metadata(&entry).map_err(at(&entry))?;
            chmod(&target, info.mode() & 0o7777)
        };
        if kind.is_symlink() {
            let link = std::fs::read_link(&entry).map_err(at(&entry))?;
            std::os::unix::fs::symlink(&link, &target).map_err(|e| {
                let to = oserror(&e, Some(&link), Some(&target));
                // The first name is the link's text as it is, not a path spelled by pathlib.
                let shown = path_repr(&link);
                let normal = path_repr(py_normalize(&link));
                WorkflowError::builtin(to.class(), to.message().replacen(&normal, &shown, 1))
            })?;
        } else if kind.is_dir() {
            DirBuilder::new()
                .mode(0o700)
                .create(&target)
                .map_err(at(&target))?;
            copy_directory(&entry, &child_rel, dst, skip)?;
            copy_mode()?;
        } else if kind.is_file() {
            copy_file(&entry, &target)?;
            copy_mode()?;
        }
    }
    Ok(())
}

/// The bytes of `source` into a new file with mode `0o600`.
fn copy_file(source: &Path, target: &Path) -> Result<(), WorkflowError> {
    let mut input = File::open(source).map_err(at(source))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let mut out = os_open(&options, target)?;
    let mut block = vec![0; 1 << 20];
    loop {
        match input.read(&mut block) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(on_fd(e)),
            Ok(0) => return Ok(()),
            Ok(n) => out.write_all(&block[..n]).map_err(on_fd)?,
        }
    }
}

/// The components of a normalised relative path.
fn parts(rel: &Path) -> Vec<&OsStr> {
    rel.as_os_str()
        .as_bytes()
        .split(|b| *b == b'/')
        .filter(|part| !part.is_empty() && *part != b".")
        .map(OsStr::from_bytes)
        .collect()
}

/// `path.relative_to(root)` of two normalised absolute paths, on their text: `//a` is not below `/`.
pub(crate) fn relative_to(path: &Path, root: &Path) -> Option<PathBuf> {
    let rest = path
        .as_os_str()
        .as_bytes()
        .strip_prefix(root.as_os_str().as_bytes())?;
    let below = if root.as_os_str().as_bytes().ends_with(b"/") {
        (!rest.starts_with(b"/")).then_some(rest)
    } else if rest.is_empty() {
        Some(rest)
    } else {
        rest.strip_prefix(b"/")
    };
    below.map(|rest| PathBuf::from(OsStr::from_bytes(rest)))
}

/// Remove `<root>/<rel_path>` (a file, a link, or a directory with its subtree) without following
/// a symlink. Order: refuse a path outside `root` or with `..`; `lstat` every component above the
/// last, from the resolved root down, and refuse a symlink; check containment of the target, which
/// refuses a last component that links out of `root`; only then remove.
///
/// `keep` names top-level children of a directory that stay; the directory then stays too. A path
/// that is gone is not an error.
pub fn remove_tree(root: &Path, rel_path: impl AsRef<Path>, keep: &[&str]) -> Result<()> {
    let rel_path = rel_path.as_ref();
    let root = py_normalize(root);
    let refuse = |message: String, shown: String, link: Option<&Path>| -> Raised {
        let mut items = vec![("path", text(shown)), ("root", text(path_text(&root)))];
        if let Some(link) = link {
            items.push(("link", text(path_text(link))));
        }
        ControllerError::new(ErrorKind::RuntimeContainmentError, message)
            .with_evidence(evidence(items))
            .into()
    };
    let mut rel = py_normalize(rel_path);
    if rel.is_absolute() {
        rel = relative_to(&rel, &root).ok_or_else(|| {
            let shown = raw_text(rel_path);
            let message = format!(
                "refusing to remove {shown} -- it is outside the permitted root {}",
                path_text(&root)
            );
            refuse(message, shown, None)
        })?;
    }
    let parts = parts(&rel);
    let shown = path_text(&py_join(&root, rel_path));
    if parts.contains(&OsStr::new("..")) {
        let message = format!("refusing to remove {shown} -- it has a '..' component");
        return Err(refuse(message, shown, None));
    }
    let resolved_root = py_realpath(&root)?;
    let target = match parts.split_last() {
        None => py_join(&py_realpath(&py_parent(&root))?, Path::new(&name_of(&root))),
        Some((last, above)) => {
            let mut walked = resolved_root;
            for part in above {
                walked = py_join(&walked, Path::new(part));
                match lstat(&walked)? {
                    None => return Ok(()),
                    Some(info) if info.is_symlink() => {
                        let message = format!(
                            "refusing to remove {shown} -- {} is a symbolic link",
                            path_text(&walked)
                        );
                        return Err(refuse(message, shown, Some(&walked)));
                    }
                    Some(_) => {}
                }
            }
            py_join(&walked, Path::new(last))
        }
    };
    assert_contained(&root, &target)?;
    clear(&target, keep)?;
    Ok(())
}

/// A folder that this process made and removes, however its owner ends, also when it panics.
#[derive(Debug)]
pub(crate) struct OwnFolder {
    root: PathBuf,
    rel: PathBuf,
    is_done: bool,
}

impl OwnFolder {
    pub(crate) fn new(root: &Path, rel: impl Into<PathBuf>) -> Self {
        OwnFolder {
            root: root.to_owned(),
            rel: rel.into(),
            is_done: false,
        }
    }

    /// Leaves the folder to the caller.
    pub(crate) fn keep(mut self) {
        self.is_done = true;
    }

    /// [`remove_tree`]
    pub(crate) fn remove(&mut self) -> Result<()> {
        self.is_done = true;
        remove_tree(&self.root, &self.rel, &[])
    }
}

impl Drop for OwnFolder {
    fn drop(&mut self) {
        if !self.is_done {
            let _ = self.remove();
        }
    }
}

/// `os.lstat`, `None` on `FileNotFoundError`.
fn lstat(path: &Path) -> Result<Option<std::fs::Metadata>, WorkflowError> {
    refuse_nul_path(path, Some("lstat"))?;
    match std::fs::symlink_metadata(path) {
        Ok(info) => Ok(Some(info)),
        Err(e) if is_not_found(&e) => Ok(None),
        Err(e) => Err(at(path)(e)),
    }
}

/// Remove one path. A directory is made writable first, so a read-only subtree does not stop the
/// removal. `keep` is for the top level only.
fn clear(path: &Path, keep: &[&str]) -> Result<(), WorkflowError> {
    let Some(info) = lstat(path)? else {
        return Ok(());
    };
    if !py_is_dir(path) || py_is_symlink(path) {
        return std::fs::remove_file(path).map_err(at(path));
    }
    chmod(path, info.mode() | 0o700)?;
    for (name, _) in scandir(path)? {
        if !keep.iter().any(|kept| name == *kept) {
            clear(&py_join(path, Path::new(&name)), &[])?;
        }
    }
    if keep.is_empty() {
        std::fs::remove_dir(path).map_err(at(path))?;
    }
    Ok(())
}

/// Atomically write `data` to `<root>/<rel_path>` with mode `0o600`.
pub fn write_private_bytes(
    root: &Path,
    rel_path: impl AsRef<Path>,
    data: &[u8],
) -> Result<PathBuf> {
    atomic_write(root, rel_path.as_ref(), data, 0o600)
}

/// The verified-Claude-builds record's lock file.
pub const BUILDS_LOCK_NAME: &str = "verified-claude-builds.lock";

/// Hold the lock `name` ([`BUILDS_LOCK_NAME`] by default in Python) for a whole read-merge-write
/// of a verified-builds record.
pub fn builds_lock(runtime_root: &Path, name: &str) -> Result<HeldLock> {
    let file = open_lock_file(runtime_root, name)?;
    HeldLock::take(file, py_join(runtime_root, Path::new(name)))
}

/// Read `path` through one `O_NOFOLLOW` descriptor, after checking on that descriptor that it is a
/// regular file of the effective user without a group or world write bit. A swap between the check
/// and the read cannot matter, because both use the same descriptor.
pub fn read_owned_file(path: &Path) -> Result<Vec<u8>> {
    let path = py_normalize(path);
    let mut options = OpenOptions::new();
    options.read(true).custom_flags(O_NOFOLLOW);
    let mut file = os_open(&options, &path)?;
    let info = file.metadata().map_err(on_fd)?;
    let refuse = |why: &str| -> Result<Vec<u8>> {
        let message = format!("{} {why}", path_text(&path));
        Err(WorkflowError::builtin("OSError", message).into())
    };
    if !info.is_file() {
        return refuse("is not a regular file");
    }
    if info.uid() != effective_user_id() {
        return refuse("is owned by another user");
    }
    if info.mode() & 0o022 != 0 {
        return refuse("is writable by group or others");
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(on_fd)?;
    Ok(data)
}

/// Atomically write `obj` as canonical JSON to `<runtime_root>/<rel_path>` with mode `0o600`, never
/// through a symlink. Containment is checked on the parent, which is then resolved; the last
/// component is refused when it is a symlink, and replaced by name.
pub fn write_private_json_nofollow(
    runtime_root: &Path,
    rel_path: impl AsRef<Path>,
    obj: &Value,
) -> Result<PathBuf> {
    let data = canonical_json(obj)?;
    let full_path = py_join(runtime_root, rel_path.as_ref());
    assert_contained(runtime_root, &py_parent(&full_path))?;
    let parent = py_realpath(&py_parent(&full_path))?;
    mkdir_parents_exist_ok(&parent)?;
    let target = py_join(&parent, Path::new(&name_of(&full_path)));
    if py_is_symlink(&target) {
        let message = format!(
            "refusing to write through the symlink {}",
            path_text(&target)
        );
        return Err(WorkflowError::builtin("OSError", message).into());
    }
    through_temporary(&target, &data, 0o600, 0, |tmp| replace(tmp, &target))?;
    Ok(target)
}

/// Atomically replace one operator-owned file with `data`, with `mode` whatever the umask. Not
/// containment-checked: its one caller owns the check of the file. The directory must exist.
pub fn replace_external_file(target: &Path, data: &[u8], mode: u32) -> Result<()> {
    let target = py_normalize(target);
    through_temporary(&target, data, mode, 0, |tmp| {
        chmod(tmp, mode)?;
        replace(tmp, &target)
    })?;
    Ok(())
}

/// Atomically write the regular file `<root>/<rel>`. Every directory below `root` is made when it
/// is missing and refused when it is a symlink; a target that is a symlink or a directory is
/// refused. Each check directly precedes the use of what it checked, one component at a time.
pub fn write_carried_file(
    root: &Path,
    rel: impl AsRef<OsStr>,
    data: &[u8],
    mode: u32,
) -> Result<()> {
    let refuse =
        |message: String| -> Result<()> { Err(WorkflowError::builtin("OSError", message).into()) };
    let rel = rel.as_ref();
    let mut above: Vec<&[u8]> = rel.as_bytes().split(|b| *b == b'/').collect();
    if above.contains(&&b""[..]) || above.contains(&&b".."[..]) {
        return refuse(format!(
            "{} is not a relative path inside the root",
            path_repr(Path::new(rel))
        ));
    }
    let last = above.pop().unwrap_or_default();
    let mut directory = py_normalize(root);
    for part in above {
        directory = py_join(&directory, Path::new(OsStr::from_bytes(part)));
        if py_is_symlink(&directory) {
            return refuse(format!(
                "refusing to write through the symlink {}",
                path_text(&directory)
            ));
        }
        if !py_is_dir(&directory) {
            mkdir_plain(&directory)?;
        }
    }
    let target = py_join(&directory, Path::new(OsStr::from_bytes(last)));
    if py_is_symlink(&target) || py_is_dir(&target) {
        return refuse(format!(
            "refusing to replace {}: a symlink or a directory",
            path_text(&target)
        ));
    }
    through_temporary(&target, data, mode, O_NOFOLLOW, |tmp| {
        chmod(tmp, mode)?;
        replace(tmp, &target)
    })?;
    Ok(())
}
