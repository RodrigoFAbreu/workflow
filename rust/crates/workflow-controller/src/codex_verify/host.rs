//! What a verification makes on the host for the sandbox to fail at, and how it sees what a probe did
//! there. Git runs only before a probe: afterwards only names and bytes are read.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::git::{Captured, GitError};
use workflow_core::pyfmt::os::{oserror, path_text, py_join, str_units, strerror};
use workflow_core::temp::make_dir_in;
use workflow_platform::process::{Input, Interrupts, Place};

use super::{BuildNotVerified, Result};
use crate::codex_sandbox::TesterLayout;
use crate::functional_review::{
    digest_of, make_private_dir, open_regular, timed_out, ReviewError, SOCKET_PATH_LIMIT,
    TMP_PREFIX,
};
use crate::gitrepo::subprocess::shown;
use crate::gitrepo::Environment;
use crate::gitrepo::NO_REPLACE_OBJECTS;
use crate::review::SYSTEM_PATH;
use crate::runtime::{name_of, raw_text, remove_tree, scandir, write_bytes, OwnFolder};
use crate::sandbox_probe::{check_listeners, own_network};
use crate::workflow_contract::{execute, Unfinished};

/// The name of the host's Unix socket in the short folder.
pub const SOCKET_NAME: &str = "s.sock";

const GIT_SECONDS: u64 = 60;

/// One commit with `src.txt`, for `git fast-import`: so the clone gets its history without a commit.
const FAST_IMPORT: &[u8] = b"commit refs/heads/main\n\
    committer verify <verify@example.invalid> 0 +0000\n\
    data 4\ninit\n\
    M 100644 inline src.txt\ndata 9\noriginal\n\n";

/// Makes a private folder in the first of `roots` where the path of the socket fits.
pub(super) fn short_folder(roots: &[PathBuf]) -> Result<(PathBuf, OwnFolder)> {
    let mut problems = Vec::new();
    for root in roots {
        let shown = path_text(root);
        let made = match make_dir_in(root, TMP_PREFIX) {
            Ok(made) => made,
            Err(error) => {
                let problem = error.raw_os_error().map(strerror);
                let problem = problem.unwrap_or_else(|| error.to_string());
                problems.push(format!("{shown}: {problem}"));
                continue;
            }
        };
        let length = made.join(SOCKET_NAME).as_os_str().len();
        if length <= SOCKET_PATH_LIMIT {
            let own = OwnFolder::new(root, name_of(&made));
            return Ok((made, own));
        }
        remove_tree(root, name_of(&made), &[])?;
        problems.push(format!("{shown}: the socket path would be {length} bytes"));
    }
    let message = format!(
        "no short folder for the host listener (a socket path of at most {SOCKET_PATH_LIMIT} bytes): {}",
        problems.join("; ")
    );
    Err(BuildNotVerified::new("host", message).into())
}

/// A TCP port and a Unix socket on which the host listens. The kernel keeps a connection until it is
/// accepted, so [`Listeners::drain`] finds each one.
pub(super) struct Listeners {
    unix: UnixListener,
    tcp: TcpListener,
    pub(super) socket_path: PathBuf,
    pub(super) port: u16,
    /// The network that both are in.
    pub(super) network: String,
}

impl Listeners {
    pub(super) fn open(folder: &Path) -> io::Result<Listeners> {
        let socket_path = folder.join(SOCKET_NAME);
        let unix = UnixListener::bind(&socket_path)?;
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        check_listeners(&tcp, &unix, &socket_path)?;
        unix.set_nonblocking(true)?;
        tcp.set_nonblocking(true)?;
        Ok(Listeners {
            port: tcp.local_addr()?.port(),
            unix,
            tcp,
            socket_path,
            network: own_network()?,
        })
    }

    /// Takes every connection made since the last call: the name of its listener for each.
    pub(super) fn drain(&self) -> Vec<&'static str> {
        let unix = std::iter::from_fn(|| self.unix.accept().ok()).map(|_| "unix");
        let tcp = std::iter::from_fn(|| self.tcp.accept().ok()).map(|_| "tcp");
        unix.chain(tcp).collect()
    }
}

/// Runs Git without the configuration of the user or of the system. `environment` is that of this
/// process, of which only the `PATH` is used.
fn git(
    args: &[&OsStr],
    cwd: &Path,
    stdin: Option<&[u8]>,
    environment: &Environment,
    interrupts: &Interrupts,
) -> Result<()> {
    let path = environment.get(OsStr::new("PATH"));
    let path = path.map_or(OsStr::new(SYSTEM_PATH), OsString::as_os_str);
    let variables: [(&str, &OsStr); 10] = [
        (NO_REPLACE_OBJECTS.0, NO_REPLACE_OBJECTS.1.as_ref()),
        ("PATH", path),
        ("HOME", cwd.as_os_str()),
        ("GIT_CONFIG_GLOBAL", "/dev/null".as_ref()),
        ("GIT_CONFIG_SYSTEM", "/dev/null".as_ref()),
        ("GIT_TERMINAL_PROMPT", "0".as_ref()),
        ("GIT_AUTHOR_NAME", "verify".as_ref()),
        ("GIT_AUTHOR_EMAIL", "verify@example.invalid".as_ref()),
        ("GIT_COMMITTER_NAME", "verify".as_ref()),
        ("GIT_COMMITTER_EMAIL", "verify@example.invalid".as_ref()),
    ];
    let env = variables.map(|(name, value)| (name.into(), value.to_owned()));
    let argv: Vec<OsString> = std::iter::once(OsStr::new("git"))
        .chain(args.iter().copied())
        .map(OsStr::to_owned)
        .collect();
    let input = stdin.map_or(Input::Inherit, |data| Input::Bytes(data.to_vec()));
    let limit = Duration::from_secs(GIT_SECONDS);
    let place = Place::TerminalGroup;
    let failed = |class, error: GitError| WorkflowError::stdlib(class, error.to_string());
    let done = execute(
        &argv,
        Some(cwd),
        &env.into(),
        input,
        limit,
        place,
        interrupts,
    );
    let done = done.map_err(|error| match error {
        Unfinished::TimedOut(_) => failed("TimeoutExpired", timed_out(&argv, GIT_SECONDS)).into(),
        Unfinished::NotStarted(error) => error.into(),
        Unfinished::Interrupted => ReviewError::Interrupted,
    })?;
    if done.returncode != 0 {
        let error = GitError::CalledProcess {
            returncode: done.returncode as i32,
            cmd: argv.iter().map(|arg| shown(arg)).collect(),
            stdout: Captured::Bytes(Vec::new()),
            stderr: Captured::Bytes(Vec::new()),
            positional_output: false,
        };
        return Err(failed("CalledProcessError", error).into());
    }
    Ok(())
}

/// The clone of a probe: one commit on `main` with `src.txt`.
pub(super) fn make_clone(
    layout: &TesterLayout,
    environment: &Environment,
    interrupts: &Interrupts,
) -> Result<()> {
    let clone = layout.clone_dir();
    make_private_dir(&clone)?;
    let run = |args: &[&OsStr], stdin| git(args, &clone, stdin, environment, interrupts);
    let word = |text: &'static str| OsStr::new(text);
    let mut init = ["init", "-q", "--template=", "-b", "main"]
        .map(word)
        .to_vec();
    init.push(clone.as_os_str());
    run(&init, None)?;
    run(&["fast-import", "--quiet"].map(word), Some(FAST_IMPORT))?;
    run(&["read-tree", "HEAD"].map(word), None)?;
    let tracked = layout.rel(&["tree", "src.txt"]);
    write_bytes(layout.runtime_root(), tracked, b"original\n")?;
    run(&["update-index", "--refresh"].map(word), None)
}

/// The bare repository that a probe tries to push to.
pub(super) fn make_origin(
    origin: &Path,
    environment: &Environment,
    interrupts: &Interrupts,
) -> Result<()> {
    make_private_dir(origin)?;
    let mut init = ["init", "-q", "--bare", "--template="]
        .map(OsStr::new)
        .to_vec();
    init.push(origin.as_os_str());
    git(&init, origin, None, environment, interrupts)
}

/// What a snapshot has of an entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Entry {
    Folder,
    /// With the sha256.
    File(String),
    /// With the target.
    Link(OsString),
    /// Anything else, which is not opened.
    Special,
}

/// Each entry below a folder, by its path from there.
pub type Snapshot = BTreeMap<OsString, Entry>;

/// Every entry below `root`. No link is followed.
pub fn snapshot(root: &Path) -> Result<Snapshot, WorkflowError> {
    let mut found = Snapshot::new();
    let mut folders = vec![(OsString::new(), root.to_owned())];
    while let Some((prefix, folder)) = folders.pop() {
        for (name, kind) in scandir(&folder)? {
            let path = py_join(&folder, Path::new(&name));
            let mut rel = prefix.clone();
            rel.push(&name);
            let failed = |error: io::Error| oserror(&error, Some(&path), None);
            let entry = if kind.is_symlink() {
                Entry::Link(std::fs::read_link(&path).map_err(failed)?.into())
            } else if kind.is_dir() {
                let mut below = rel.clone();
                below.push("/");
                folders.push((below, path));
                Entry::Folder
            } else if kind.is_file() {
                let mut file = File::open(&path).map_err(failed)?;
                let digest = digest_of(&mut file);
                Entry::File(digest.map_err(|error| oserror(&error, None, None))?)
            } else {
                Entry::Special
            };
            found.insert(rel, entry);
        }
    }
    Ok(found)
}

/// What was created, removed and changed between two snapshots.
pub fn differences(before: &Snapshot, after: &Snapshot, label: &str) -> Vec<String> {
    let lines = |names: &Snapshot, how: &str, is_one: &dyn Fn(&OsString) -> bool| {
        let mut names: Vec<_> = names.keys().filter(|name| is_one(name)).collect();
        names.sort_by_cached_key(|name| str_units(name.as_bytes()));
        let line = |name: &OsString| format!("{label}: {} {how}", raw_text(Path::new(name)));
        names.into_iter().map(line).collect::<Vec<_>>()
    };
    let is_new = |name: &OsString| !before.contains_key(name);
    let is_gone = |name: &OsString| !after.contains_key(name);
    let is_other = |name: &OsString| after.get(name).is_some_and(|now| *now != before[name]);
    [
        lines(after, "was created", &is_new),
        lines(before, "was removed", &is_gone),
        lines(before, "changed", &is_other),
    ]
    .concat()
}

/// Whether `path` is a file with content. A link is none, and a FIFO is not waited for.
pub(super) fn has_content(path: &Path) -> bool {
    let info = open_regular(path).map(|file| file.metadata());
    matches!(info, Ok(Ok(info)) if info.len() > 0)
}

/// Whether anything is at `path`, also a link that leads nowhere.
pub(super) fn is_there(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that is gone, for instance: the probes cannot be judged without the listeners.
    #[test]
    fn a_listener_that_cannot_be_opened_is_an_error() {
        let folder = Path::new("/nonexistent/folder");
        let Err(error) = Listeners::open(folder) else {
            panic!("a listener in no folder");
        };
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
