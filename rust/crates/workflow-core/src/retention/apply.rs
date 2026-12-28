pub(super) mod archive;
#[cfg(test)]
mod owners;
mod prune;
mod remove;

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, Metadata, TryLockError};
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use crate::forge::repository_matches;
use crate::git::{self, Captured, CwdRepr, GitEnv, GitError, SubprocessCall};
use crate::programs::HostPrograms;
use crate::pyfmt::os::{errno_name, path_text, py_realpath, strerror};
use crate::pyfmt::py_repr_str;
use crate::retention_archive::{self as tar, Record};
use crate::tar_writer::Kind;
use crate::wferr::Error as PythonError;

use super::walk::{child_path, fd_path, open_directory};
use super::{
    build_report, expanduser, open_review_root, valid_id, ReadErrors, ReportContext, ReportError,
    ReportOptions, RetentionError, ARCHIVE_SUFFIX, DEFAULT_TTL_DAYS, KEEP_RECENT,
};

pub use archive::archive_item;
pub(super) use archive::archive_item_with_warning;
pub use prune::prune_archives;
pub use remove::remove_item;

const INDEX: &str = "index.jsonl";
const REMOVING: &str = ".removing";
const NOTHING: &str = "nothing was written or removed";

pub struct ApplyOptions<'a> {
    pub archive_root: &'a Path,
    pub now: i64,
    pub apply: bool,
    pub zstd: Option<&'a OsStr>,
}

#[derive(Debug)]
enum Failure {
    Report(ReportError),
    Io(io::Error),
}

impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<ReportError> for Failure {
    fn from(error: ReportError) -> Self {
        Self::Report(error)
    }
}

impl From<PythonError> for Failure {
    fn from(error: PythonError) -> Self {
        Self::Report(error.into())
    }
}

impl From<tar::Error> for Failure {
    fn from(error: tar::Error) -> Self {
        match error {
            tar::Error::Io(error) => Self::Io(error),
            tar::Error::Refused(error) => refuse(
                error.code,
                path_text(Path::new(OsStr::from_bytes(&error.message))),
                path_text(Path::new(OsStr::from_bytes(&error.next_step))),
            ),
        }
    }
}

type R<T> = Result<T, Failure>;

type Probe = Box<dyn Fn(&str) -> io::Result<()>>;

thread_local! {
    static APPLY_PROBE: RefCell<Option<Probe>> = const { RefCell::new(None) };
}

#[cfg(test)]
type StatHook = Box<dyn FnMut(&str) -> Option<i32>>;
#[cfg(test)]
type SyncHook = Box<dyn FnMut(&File)>;

#[cfg(test)]
thread_local! {
    /// The errno the `lstat_at` of a name fails with, asked at each call.
    static STAT_FAULT: RefCell<Option<StatHook>> = const { RefCell::new(None) };
    /// Sees the descriptor of each `sync`, before the sync.
    static BEFORE_SYNC: RefCell<Option<SyncHook>> = const { RefCell::new(None) };
}

/// Install a fixture hook for one call in the parity shim. Production callers
/// have no hook. The guard clears the slot even when the caller unwinds.
pub(crate) fn with_probe<T>(probe: Probe, action: impl FnOnce() -> T) -> T {
    struct Clear;
    impl Drop for Clear {
        fn drop(&mut self) {
            APPLY_PROBE.with(|slot| {
                slot.replace(None);
            });
        }
    }
    APPLY_PROBE.with(|slot| assert!(slot.replace(Some(probe)).is_none()));
    let _guard = Clear;
    action()
}

fn probe(step: &str) -> io::Result<()> {
    APPLY_PROBE.with(|slot| match slot.borrow().as_ref() {
        Some(call) => call(step),
        None => Ok(()),
    })
}

fn refuse(code: impl Into<String>, message: impl Into<String>, step: impl Into<String>) -> Failure {
    Failure::Report(RetentionError::new(code, message, step).into())
}

fn why(error: &io::Error) -> String {
    error
        .raw_os_error()
        .map_or_else(|| error.to_string(), strerror)
}

fn detail(error: &io::Error) -> String {
    let name = error
        .raw_os_error()
        .map_or_else(|| "OSError".into(), errno_name);
    format!("{name} {}", why(error))
}

fn stray(command: &str, error: &io::Error, step: &str) -> Failure {
    refuse(
        "unreadable",
        format!(
            "{command} stopped on an unexpected I/O error: {}",
            detail(error)
        ),
        step,
    )
}

fn backstop<T>(result: R<T>, command: &str, step: &str) -> Result<T, ReportError> {
    result.map_err(|error| match error {
        Failure::Io(error) => match stray(command, &error, step) {
            Failure::Report(error) => error,
            Failure::Io(_) => unreachable!(),
        },
        Failure::Report(error) => error,
    })
}

fn at(dir: &File, name: impl AsRef<OsStr>) -> io::Result<PathBuf> {
    child_path(&fd_path(dir), name.as_ref())
}

fn mkdir(path: &Path) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

fn lstat_raw(dir: &File, name: impl AsRef<OsStr>) -> io::Result<Option<Metadata>> {
    lstat_raw_with(dir, name, fs::symlink_metadata)
}

fn lstat_raw_with(
    dir: &File,
    name: impl AsRef<OsStr>,
    stat: impl FnOnce(PathBuf) -> io::Result<Metadata>,
) -> io::Result<Option<Metadata>> {
    match stat(at(dir, name)?) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        result => result.map(Some),
    }
}

fn lstat_at(dir: &File, name: &str, shown: &Path, code: &str, after: &str) -> R<Option<Metadata>> {
    #[cfg(test)]
    if let Some(errno) = STAT_FAULT.with(|hook| hook.borrow_mut().as_mut().and_then(|h| h(name))) {
        return lstat_at_with(dir, name, shown, code, after, |_| {
            Err(io::Error::from_raw_os_error(errno))
        });
    }
    lstat_at_with(dir, name, shown, code, after, fs::symlink_metadata)
}

fn lstat_at_with(
    dir: &File,
    name: &str,
    shown: &Path,
    code: &str,
    after: &str,
    stat: impl FnOnce(PathBuf) -> io::Result<Metadata>,
) -> R<Option<Metadata>> {
    lstat_raw_with(dir, name, stat).map_err(|error| {
        let shown = path_text(shown);
        refuse(
            code,
            format!("{shown} cannot be examined: {}", detail(&error)),
            format!("check the permissions of {shown} and of the directory that holds it; {after}"),
        )
    })
}

fn is_real_dir(dir: Option<&File>, id: &str) -> bool {
    dir.and_then(|dir| lstat_raw(dir, id).ok().flatten())
        .is_some_and(|info| info.is_dir())
}

fn sync(file: &File, what: &str, code: &str, where_: &str, step: &str) -> R<()> {
    #[cfg(test)]
    BEFORE_SYNC.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook(file);
        }
    });
    probe(step).and_then(|()| file.sync_all()).map_err(|error| {
        refuse(
            code,
            format!("{what} could not be made durable: {}", why(&error)),
            format!("check the file system and free space; {where_}"),
        )
    })
}

fn lock(dir: &File, holders: &str) -> R<()> {
    dir.try_lock().map_err(|error| match error {
        TryLockError::WouldBlock => refuse(
            "archive_busy",
            format!("another {holders} run holds this repository's archive directory"),
            "wait for it to finish, then run it again",
        ),
        TryLockError::Error(error) => error.into(),
    })
}

fn remove_quietly(action: impl FnOnce() -> io::Result<()>, problems: &mut Vec<String>, what: &str) {
    if let Err(error) = action() {
        if error.kind() != io::ErrorKind::NotFound {
            problems.push(format!("{what}: {}", why(&error)));
        }
    }
}

fn check_id(id: &str, verb: &str, step: &str) -> R<()> {
    if !valid_id(id) {
        return Err(refuse(
            "invalid_id",
            format!(
                "{} is not a work item id the {verb} accepts",
                py_repr_str(id)
            ),
            step,
        ));
    }
    Ok(())
}

fn check_platform(context: &ReportContext<'_>) -> R<()> {
    if !context.platform_ok {
        return Err(refuse(
            concat!("path_un", "safe"),
            "this platform has no descriptor-relative file access",
            "run it on Linux or macOS",
        ));
    }
    Ok(())
}

fn archive_base(path: &Path, context: &ReportContext<'_>) -> R<PathBuf> {
    let expanded = expanduser(path, context).unwrap_or_else(|_| path.to_owned());
    let absolute = if expanded.as_os_str().is_empty() {
        std::env::current_dir()?
    } else {
        std::path::absolute(expanded)?
    };
    Ok(PathBuf::from(OsString::from_vec(
        crate::pyfmt::posixpath::normpath(absolute.as_os_str().as_bytes()),
    )))
}

fn archive_dir_error(path: &Path) -> Failure {
    let path = path_text(path);
    refuse(
        concat!("archive_dir_un", "safe"),
        format!("{path} is a symlink or not a directory"),
        format!("replace {path} by a real directory, or choose another --archive-root"),
    )
}

fn component_error(path: &Path, error: &io::Error) -> Failure {
    if matches!(error.raw_os_error(), Some(20 | 40)) {
        return archive_dir_error(path);
    }
    let path = path_text(path);
    refuse(
        "unreadable",
        format!("{path} cannot be opened for reading: {}", why(error)),
        format!("grant read access to {path} for this user, or choose another --archive-root"),
    )
}

fn walk_chain(
    path: &Path,
    chain: &mut Vec<File>,
    mut created: Option<&mut Vec<(usize, OsString)>>,
) -> R<bool> {
    let mut shown = PathBuf::from("/");
    chain.push(open_directory(&shown)?);
    for part in path.components().filter_map(|part| match part {
        std::path::Component::Normal(name) => Some(name),
        _ => None,
    }) {
        shown.push(part);
        let parent = chain.len() - 1;
        let child = at(&chain[parent], part)?;
        match open_directory(&child) {
            Ok(dir) => {
                chain.push(dir);
                continue;
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(component_error(&shown, &error)),
        }
        let Some(created) = created.as_deref_mut() else {
            return Ok(false);
        };
        match probe("chain.mkdir").and_then(|()| mkdir(&child)) {
            Ok(()) => created.push((parent, part.into())),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(refuse(
                    "place_failed",
                    format!("{} cannot be created: {}", path_text(&shown), why(&error)),
                    "check the permissions and free space of the archive root",
                ))
            }
        }
        chain.push(open_directory(&child).map_err(|error| component_error(&shown, &error))?);
    }
    Ok(true)
}

struct Destination {
    resolved: PathBuf,
    chain: Vec<File>,
    exists: bool,
}

impl Destination {
    fn dir(&self) -> Option<&File> {
        self.exists
            .then(|| self.chain.last().expect("complete chain"))
    }
}

fn underneath(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root.trim_end_matches('/'))
            .is_some_and(|tail| tail.starts_with('/'))
}

fn check_read_errors(report: &Value, path: &Path, verb: &str) -> R<()> {
    for entry in cli_array(&report["read_errors"]) {
        if underneath(cli_text(&entry["path"]), &path_text(path)) {
            return Err(refuse(
                "unreadable",
                format!(
                    "{} cannot be read ({})",
                    cli_text(&entry["path"]),
                    cli_text(&entry["error"])
                ),
                format!("repair it; the engine does not {verb} from a partial view"),
            ));
        }
    }
    Ok(())
}

fn select_destination(root: &Path, report: &Value, base: &Path, verb: &str) -> R<Destination> {
    let (_, name) = cli_text(&report["repository"])
        .split_once('/')
        .expect("validated repository");
    let unresolved = base.join(name);
    let resolved = py_realpath(&unresolved).map_err(PythonError::from)?;
    if underneath(&path_text(&resolved), &path_text(root)) {
        return Err(refuse(
            "archive_inside_repository",
            format!(
                "the archive directory {} is inside the repository",
                path_text(&resolved)
            ),
            "choose an --archive-root outside the checkout",
        ));
    }
    match fs::symlink_metadata(&unresolved) {
        Ok(info) if !info.is_dir() => return Err(archive_dir_error(&unresolved)),
        Err(error) if !matches!(error.raw_os_error(), Some(2 | 20)) => {
            return Err(component_error(&unresolved, &error))
        }
        _ => {}
    }
    check_read_errors(report, &unresolved, verb)?;
    let mut chain = Vec::new();
    let exists = walk_chain(&resolved, &mut chain, None)?;
    Ok(Destination {
        resolved,
        chain,
        exists,
    })
}

struct Finished {
    root: PathBuf,
    review: Option<File>,
    repository: Value,
    pull_request: Value,
    report: Value,
    dest: Destination,
}

impl Finished {
    /// OWNER/NAME of the item's pull request, as the forge answered in this run.
    fn us(&self) -> Option<&str> {
        archive::repository_of(&self.pull_request["url"])
    }
}

fn select_finished(
    context: &ReportContext<'_>,
    repo: &Path,
    id: &str,
    options: &ApplyOptions<'_>,
    verb: &str,
) -> R<Finished> {
    check_id(id, verb, "pass the id exactly as the report lists it")?;
    check_platform(context)?;
    let root = py_realpath(repo).map_err(PythonError::from)?;
    let mut errors = ReadErrors::new();
    let review = open_review_root(&root, &mut errors);
    if review.is_none() && !errors.is_empty() {
        let shown = path_text(&root.join(".ai-review"));
        if errors
            .values()
            .any(|(_, why)| matches!(why.as_str(), "symlink: not followed" | "not a directory"))
        {
            return Err(refuse(
                concat!("path_un", "safe"),
                format!("{shown} is not a real directory"),
                "replace it by a real directory; the engine reads nothing through a link",
            ));
        }
        return Err(refuse(
            "unreadable",
            format!("{shown} cannot be read"),
            "grant read access to it",
        ));
    }
    let base = archive_base(options.archive_root, context)?;
    let report = build_report(
        context,
        &root,
        &ReportOptions {
            archive_root: &base,
            ttl_days: DEFAULT_TTL_DAYS,
            now: options.now,
            review_root: review.as_ref(),
        },
    )?;
    let Some(record) = cli_array(&report["finished"])
        .iter()
        .find(|row| row["work_item_id"] == id)
    else {
        if let Some(record) = cli_array(&report["not_finished"])
            .iter()
            .find(|row| row["work_item_id"] == id)
        {
            let reason = cli_text(&record["reason"]);
            let done = if verb == "archive" {
                "archived"
            } else {
                "removed"
            };
            return Err(refuse(
                format!("not_finished:{reason}"),
                format!("{id} is not finished ({reason})"),
                format!("only an item the report lists as finished can be {done}"),
            ));
        }
        if cli_array(&report["kept_recent"])
            .iter()
            .any(|row| row["work_item_id"] == id)
        {
            let able = if verb == "archive" {
                "archivable"
            } else {
                "removable"
            };
            return Err(refuse(
                "kept_recent",
                format!("{id} is one of the {KEEP_RECENT} most recent merged items"),
                format!("it becomes {able} when newer items are merged"),
            ));
        }
        return Err(refuse(
            "unknown_item",
            format!("{id} is not a work item of this repository"),
            "pass an id the report lists",
        ));
    };
    let dest = select_destination(&root, &report, &base, verb)?;
    Ok(Finished {
        root,
        review,
        repository: report["repository"].clone(),
        pull_request: record["pull_request"].clone(),
        report,
        dest,
    })
}

fn git_tracked(context: &ReportContext<'_>, root: &Path, id: &str, verb: &str) -> R<()> {
    let done = git::subprocess_run(
        context.forge.git,
        &SubprocessCall {
            argv: vec![
                "git".into(),
                "ls-files".into(),
                "-z".into(),
                "--".into(),
                format!(".ai-review/{id}"),
            ],
            cwd: Some((root.into(), CwdRepr::Path)),
            env: GitEnv::Inherit,
            input: None,
            text: false,
            check: false,
            timeout: None,
        },
    )
    .map_err(|error| match error {
        GitError::Spawn(_) => refuse(
            "unreadable",
            format!("git could not run: {error}"),
            "install Git",
        ),
        other => PythonError::Git(other).into(),
    })?;
    if done.returncode != 0 {
        return Err(refuse(
            "unreadable",
            "git ls-files failed",
            "run it inside a Git repository",
        ));
    }
    let Captured::Bytes(stdout) = done.stdout else {
        unreachable!("byte mode")
    };
    if stdout.iter().any(|&byte| byte != 0) {
        return Err(refuse(
            "tracked_files",
            format!("Git tracks an entry at or under .ai-review/{id}"),
            format!("this command {verb}s the untracked folder only"),
        ));
    }
    Ok(())
}

fn program(context: &ReportContext<'_>, root: &Path, options: &ApplyOptions<'_>) -> R<OsString> {
    if let Some(program) = options.zstd.filter(|name| !name.is_empty()) {
        return Ok(program.into());
    }
    let path = context.forge.environ.get("PATH");
    let found = HostPrograms::of(root)
        .map_err(crate::errors::WorkflowError::from)
        .and_then(|programs| programs.which("zstd", path.as_deref()));
    found.map_err(PythonError::from)?.ok_or_else(|| {
        refuse(
            "zstd_missing",
            "the zstd program was not found on PATH",
            "install zstd so that it is on the PATH",
        )
    })
}

fn folder_counts(entries: &[Record]) -> (usize, u64) {
    let files = entries.iter().filter(|entry| entry.kind == Kind::File);
    (files.clone().count(), files.map(|entry| entry.size).sum())
}

fn folder_view(path: &Path, entries: &[Record]) -> Value {
    use crate::pyfmt::os::str_units;

    let (files, bytes) = folder_counts(entries);
    let mut entries: Vec<_> = entries
        .iter()
        .filter(|entry| !entry.path.is_empty())
        .collect();
    entries.sort_by_cached_key(|entry| str_units(&entry.path));
    let entries: Vec<_> = entries.into_iter().map(|entry| json!({
        "path": path_text(Path::new(OsStr::from_bytes(&entry.path))),
        "type": match entry.kind {Kind::File => "file", Kind::Directory => "dir", Kind::Symlink => "symlink"},
        "bytes": entry.size,
    })).collect();
    json!({"path": path_text(path), "files": files, "bytes": bytes, "entries": entries})
}

fn same_entries(a: &[Record], b: &[Record]) -> bool {
    a.iter()
        .map(tar::comparable)
        .eq(b.iter().map(tar::comparable))
}

fn mode(options: &ApplyOptions<'_>) -> &'static str {
    if options.apply {
        "apply"
    } else {
        "dry-run"
    }
}

use super::cli::{array as cli_array, text as cli_text};
