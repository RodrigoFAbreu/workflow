//! What a parity case cannot show about the lifecycle lock: other processes. Mirrors
//! `tests/test_lock.py`. The Python side is `fcntl.flock`, the call `controller/lock.py` makes.

#[allow(dead_code)] // `answers` and `report` are for other test files
#[path = "../../workflow-pyvalue/tests/python/mod.rs"]
mod python;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use workflow_controller::errors::ErrorKind;
use workflow_controller::lock::{
    acquire_lifecycle_lock, lifecycle_lock_holders, probe_lifecycle_lock, read_pid_namespace,
    resolve_git_dir, LifecycleLock, FREE, HELD, INIT_PID_NAMESPACE, UNKNOWN,
};
use workflow_controller::runtime::Raised;

const SHIM: &str = env!("CARGO_BIN_EXE_workflow-controller-parity-shim");

/// One test at a time: a child that another test is starting holds a copy of every descriptor
/// until its `exec`, and so could keep a lock that has just been released.
fn alone() -> MutexGuard<'static, ()> {
    static ALONE: Mutex<()> = Mutex::new(());
    ALONE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new directory, removed at the end, a failed assertion included.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wc-c2-lock-{}-{n}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        Scratch(dir.canonicalize().unwrap())
    }

    fn repo() -> Self {
        let dir = Self::new();
        git(&dir.0, &["init", "-q"]);
        dir
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn git(dir: &Path, args: &[&str]) {
    let done = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@invalid"])
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status();
    assert!(done.unwrap().success(), "git {args:?}");
}

/// A configuration file with which Git takes a repository of any owner.
fn any_owner(repo: &Scratch) -> PathBuf {
    let file = repo.0.join("any-owner");
    std::fs::write(&file, "[safe]\n\tdirectory = *\n").unwrap();
    file
}

/// A child that is killed at the end of the test.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A Python process that takes the lock on `path`, says so, and holds it until told to stop.
fn python_holder(path: &Path) -> Running {
    let script = "import fcntl, os, sys\n\
                  fd = os.open(sys.argv[1], os.O_RDONLY)\n\
                  fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)\n\
                  print('held', flush=True)\n\
                  sys.stdin.readline()";
    let mut child = Command::new("python3")
        .args(["-c", script])
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    assert_eq!(line, "held\n");
    Running(child)
}

fn stop(mut holder: Running) {
    holder.0.stdin.take().unwrap().write_all(b"\n").unwrap();
    assert!(holder.0.wait().unwrap().success());
}

/// Whether a Python process can take the lock on `path` now.
fn python_can_take(path: &Path) -> bool {
    let script = "import fcntl, os, sys\n\
                  fd = os.open(sys.argv[1], os.O_RDONLY)\n\
                  try:\n    fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)\n\
                  except BlockingIOError:\n    sys.exit(45)";
    let done = Command::new("python3")
        .args(["-c", script])
        .arg(path)
        .status()
        .unwrap();
    match done.code() {
        Some(0) => true,
        Some(45) => false,
        other => panic!("the Python process ended with {other:?}"),
    }
}

fn assert_active(result: Result<LifecycleLock, Raised>) {
    match result {
        Err(Raised::Refusal(e)) => assert_eq!(e.kind, ErrorKind::LifecycleWorkerActiveError),
        other => panic!("expected the worker-active refusal, not {other:?}"),
    }
}

fn when_free() -> &'static str {
    if read_pid_namespace().as_deref() == Some(INIT_PID_NAMESPACE) {
        FREE
    } else {
        UNKNOWN
    }
}

#[test]
fn a_python_holder_excludes_rust() {
    let _alone = alone();
    if !python::available() {
        return;
    }
    let repo = Scratch::repo();
    let git_dir = resolve_git_dir(&repo.0).unwrap();
    let holder = python_holder(&git_dir);
    assert_active(acquire_lifecycle_lock(&repo.0));
    assert_eq!(probe_lifecycle_lock(&repo.0).unwrap(), HELD);
    let pid = i64::from(holder.0.id());
    assert_eq!(lifecycle_lock_holders(&repo.0).unwrap(), [pid]);
    stop(holder);
    assert_eq!(probe_lifecycle_lock(&repo.0).unwrap(), when_free());
    drop(acquire_lifecycle_lock(&repo.0).unwrap());
}

#[test]
fn a_rust_holder_excludes_python_until_it_is_dropped() {
    let _alone = alone();
    if !python::available() {
        return;
    }
    let repo = Scratch::repo();
    let held = acquire_lifecycle_lock(&repo.0).unwrap();
    let git_dir = held.path().to_owned();
    assert!(!python_can_take(&git_dir));
    drop(held);
    assert!(python_can_take(&git_dir));

    // A panic drops it too.
    let unwound = std::panic::catch_unwind(|| {
        let _held = acquire_lifecycle_lock(&repo.0).unwrap();
        std::panic::resume_unwind(Box::new("stop"));
    });
    assert!(unwound.is_err());
    assert!(python_can_take(&git_dir));
}

/// `File::try_lock` is `flock(2)`: the kernel lists this process's lock as `FLOCK`, not `POSIX` or
/// `OFDLCK`, neither of which would exclude Python's.
#[test]
fn the_kernel_lists_the_lock_as_a_flock() {
    let _alone = alone();
    use std::os::unix::fs::MetadataExt;
    if when_free() == UNKNOWN {
        eprintln!("SKIP: /proc/locks may be incomplete in this pid namespace");
        return;
    }
    let repo = Scratch::repo();
    let held = acquire_lifecycle_lock(&repo.0).unwrap();
    let inode = std::fs::metadata(held.path()).unwrap().ino().to_string();
    let locks = std::fs::read_to_string("/proc/locks").unwrap();
    let pid = std::process::id().to_string();
    let kinds: Vec<&str> = locks
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|f| f.len() > 5 && f[4] == pid && f[5].ends_with(&format!(":{inode}")))
        .map(|f| f[1])
        .collect();
    assert_eq!(kinds, ["FLOCK"]);
}

/// `InheritedDescriptorTest`: a process that inherited the open file keeps the lock.
#[test]
fn a_child_that_inherited_the_lock_keeps_it() {
    let _alone = alone();
    let repo = Scratch::repo();
    let mut held = acquire_lifecycle_lock(&repo.0).unwrap();
    let inherited = held.file().unwrap().try_clone().unwrap();
    let child = Command::new("sleep").arg("60").stdin(inherited).spawn();
    let child = Running(child.unwrap());
    held.release();
    assert!(held.fd().is_none() && held.file().is_none());
    assert_active(acquire_lifecycle_lock(&repo.0));
    assert_eq!(probe_lifecycle_lock(&repo.0).unwrap(), HELD);
    drop(child);
    drop(acquire_lifecycle_lock(&repo.0).unwrap());
}

/// A child that was not given the lock does not hold it: the descriptor is close-on-exec.
#[test]
fn another_child_does_not_inherit_the_lock() {
    let _alone = alone();
    let repo = Scratch::repo();
    let held = acquire_lifecycle_lock(&repo.0).unwrap();
    let _child = Running(Command::new("sleep").arg("60").spawn().unwrap());
    drop(held);
    drop(acquire_lifecycle_lock(&repo.0).unwrap());
}

#[test]
fn acquiring_writes_nothing_into_the_target() {
    let _alone = alone();
    fn snapshot(dir: &Path, out: &mut BTreeMap<PathBuf, std::time::SystemTime>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let info = entry.metadata().unwrap();
            out.insert(entry.path(), info.modified().unwrap());
            if info.is_dir() {
                snapshot(&entry.path(), out);
            }
        }
    }
    let take = |dir: &Path| {
        let mut out = BTreeMap::new();
        snapshot(dir, &mut out);
        out
    };
    let repo = Scratch::repo();
    let before = take(&repo.0);
    let held = acquire_lifecycle_lock(&repo.0).unwrap();
    assert_eq!(take(&repo.0), before);
    drop(held);
    assert_eq!(take(&repo.0), before);
}

#[test]
fn a_linked_worktree_has_a_lock_of_its_own() {
    let _alone = alone();
    let scratch = Scratch::repo();
    git(&scratch.0, &["commit", "-q", "--allow-empty", "-m", "c"]);
    git(&scratch.0, &["worktree", "add", "-q", "--detach", "linked"]);
    let linked = scratch.0.join("linked");
    let expected = scratch.0.join(".git/worktrees/linked");
    assert_eq!(resolve_git_dir(&linked).unwrap(), expected);
    let _main = acquire_lifecycle_lock(&scratch.0).unwrap();
    let _linked = acquire_lifecycle_lock(&linked).unwrap();
}

/// `ProbeChildPidNamespaceTest`: from a pid namespace that cannot see the taker, a held lock is
/// not listed, so the answer is unknown and never free.
#[test]
fn a_probe_in_a_child_pid_namespace_never_says_free() {
    let _alone = alone();
    let unshare = |args: &[&str]| {
        let mut command = Command::new("unshare");
        command
            .args([
                "--user",
                "--map-root-user",
                "--pid",
                "--fork",
                "--mount-proc",
            ])
            .args(args);
        command
    };
    let available = unshare(&["true"]).stderr(Stdio::null()).status();
    if !available.is_ok_and(|status| status.success()) {
        eprintln!("SKIP: unprivileged user and pid namespaces are unavailable here");
        return;
    }
    let repo = Scratch::repo();
    let any_owner = any_owner(&repo);
    let held = acquire_lifecycle_lock(&repo.0).unwrap();
    let ask = |op: &str| {
        let mut child = unshare(&[SHIM])
            .env("GIT_CONFIG_GLOBAL", &any_owner)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let request = serde_json::json!({"op": op, "args": [repo.0]}).to_string();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(request.as_bytes()).unwrap();
        drop(stdin);
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    };
    assert_eq!(ask("lock.probe_lifecycle_lock"), "#str\nunknown");
    let refused = ask("lock.acquire");
    assert!(refused.contains("LifecycleWorkerActiveError"), "{refused}");
    drop(held);
    assert_eq!(ask("lock.probe_lifecycle_lock"), "#str\nunknown");
}

/// A lock outlives the process that took it while a child of that process has the descriptor. In a
/// pid namespace, where not every holder can be seen, that is unknown and never free.
#[test]
fn a_probe_in_a_child_pid_namespace_is_unknown_after_the_taker_dies() {
    let _alone = alone();
    let namespace = ["-Urpf", "--mount-proc"];
    let mut available = Command::new("unshare");
    available.args(namespace).arg("true").stderr(Stdio::null());
    let available = available.status();
    if !available.is_ok_and(|status| status.success()) {
        eprintln!("SKIP: unprivileged user and pid namespaces are unavailable here");
        return;
    }
    let repo = Scratch::repo();
    let any_owner = any_owner(&repo);
    let git_dir = resolve_git_dir(&repo.0).unwrap();
    // `flock` takes the lock and hands it to `sleep`. The shell is the namespace's first process, so
    // its end ends `sleep` too.
    let script = r#"
        flock "$1" sleep 60 & taker=$!
        tries=0
        while flock -n "$1" true; do
            tries=$((tries + 1)); [ "$tries" -lt 500 ] || exit 3; sleep 0.02
        done
        ask() { printf '%s' "$1" | "$SHIM"; echo; }
        ask "$PROBE"
        kill -9 "$taker"; wait "$taker" 2>/dev/null
        ask "$PROBE"; ask "$ACQUIRE"
    "#;
    let request = |op: &str| serde_json::json!({"op": op, "args": [repo.0]}).to_string();
    let done = Command::new("unshare")
        .args(namespace)
        .args(["sh", "-c", script, "sh"])
        .arg(&git_dir)
        .env("SHIM", SHIM)
        .env("PROBE", request("lock.probe_lifecycle_lock"))
        .env("ACQUIRE", request("lock.acquire"))
        .env("GIT_CONFIG_GLOBAL", &any_owner)
        .output()
        .unwrap();
    let answers = String::from_utf8(done.stdout).unwrap();
    let refused = answers.strip_prefix("#str\nheld\n#str\nunknown\n");
    assert!(
        refused.is_some_and(|text| text.contains("LifecycleWorkerActiveError")),
        "{answers}{}",
        String::from_utf8_lossy(&done.stderr)
    );
    drop(acquire_lifecycle_lock(&repo.0).unwrap());
}
