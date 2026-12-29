//! What `review` checks before and after a launch, where a parity case (`c17a-*`) cannot show it.
//! Named after the tests of the Controller's `tests/test_review.py`.

mod scratch_repo;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Barrier};
use std::time::Duration;

use scratch_repo::{git, Folder};
use workflow_controller::functional_review::Snapshot;
use workflow_controller::review::{
    build_copy, build_home, compare_snapshots, copy_back_credentials, git_env, settle_job_dir,
    snapshot_repository, CopyBack, JobLayout, ReviewError, CODEX_CREDENTIALS, STRIPPED_COPY_PATHS,
};
use workflow_controller::runtime::builds_lock;
use workflow_platform::process::Interrupts;

const ORIGINAL: &str = r#"{"tokens": {"refresh_token": "orig"}}"#;
const ROTATED: &str = r#"{"tokens": {"refresh_token": "rotated"}}"#;

#[test]
fn git_in_a_copy_reads_every_object_as_itself() {
    let env = git_env(Path::new("/x"));
    let value = env.get(OsStr::new("GIT_NO_REPLACE_OBJECTS"));
    assert_eq!(value.map(|value| value.as_os_str()), Some(OsStr::new("1")));
}

fn snapshot(root: &Path) -> Snapshot {
    snapshot_repository(root, None, None, &[], &Interrupts::never()).unwrap()
}

fn repository(folder: &Folder) -> PathBuf {
    let repo = folder.path().join("repo");
    folder.write("repo/a.txt", "a\n");
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    repo
}

/// `CopyTest`: what a reviewer does to the repository of its copy does not reach the real one.
#[test]
fn a_linked_worktree_gets_no_gitlink_and_cannot_reach_the_real_repository() {
    let folder = Folder::new();
    let repo = repository(&folder);
    git(&repo, &["worktree", "add", "-q", "-b", "side", "../linked"]);
    let linked = folder.path().join("linked");
    assert!(linked.join(".git").is_file());
    let runtime = linked.join(".controller/runtime");
    fs::create_dir_all(&runtime).unwrap();
    let never = Interrupts::never();
    let job = OsStr::new("jobL");
    let tree = build_copy(&linked, &runtime, job, &STRIPPED_COPY_PATHS, &never).unwrap();
    assert!(fs::symlink_metadata(tree.join(".git")).unwrap().is_dir());
    let before = snapshot(&linked);
    git(&tree, &["update-ref", "refs/heads/evil", "HEAD"]);
    git(&tree, &["config", "evil.key", "1"]);
    assert!(compare_snapshots(&before, &snapshot(&linked)).is_empty());
    assert_eq!(git(&repo, &["for-each-ref", "refs/heads/evil"]), "");
}

/// `GuardTest`: the snapshot leaves the index alone, also when its times are stale.
#[test]
fn an_unchanged_repository_compares_equal_and_the_snapshot_writes_nothing() {
    let folder = Folder::new();
    let repo = repository(&folder);
    // The same bytes with another inode: a plain `git status` would write the index again.
    fs::write(repo.join("new"), "a\n").unwrap();
    fs::rename(repo.join("new"), repo.join("a.txt")).unwrap();
    let index = repo.join(".git/index");
    let state = |path: &Path| (fs::read(path).unwrap(), fs::metadata(path).unwrap().ino());
    let own = state(&index);
    let before = snapshot(&repo);
    assert!(compare_snapshots(&before, &snapshot(&repo)).is_empty());
    assert_eq!(state(&index), own);
    assert!(!repo.join(".git/index.lock").exists());
}

/// A Ctrl-C ends the copy and the snapshot, and what the copy left is removed by the settling.
#[test]
fn a_ctrl_c_ends_the_copy_and_the_snapshot() {
    let folder = Folder::new();
    let repo = repository(&folder);
    let runtime = folder.path().join("rt");
    let job = OsStr::new("j");
    for check in 1..=3 {
        let interrupts = Interrupts::at_checks(&[check]);
        let done = build_copy(&repo, &runtime, job, &[], &interrupts);
        assert!(
            matches!(done, Err(ReviewError::Interrupted)),
            "check {check}"
        );
        settle_job_dir(&runtime, job, true).unwrap();
        assert!(!runtime.join("reviews/j/tree").exists());
    }
    let interrupts = Interrupts::at_checks(&[1]);
    let done = snapshot_repository(&repo, None, None, &[], &interrupts);
    assert!(matches!(done, Err(ReviewError::Interrupted)));
}

struct Credentials {
    folder: Folder,
    layout: JobLayout,
    digest: String,
}

impl Credentials {
    fn new() -> Self {
        let folder = Folder::new();
        let theirs = folder.write("operator/auth.json", ORIGINAL);
        fs::set_permissions(theirs, fs::Permissions::from_mode(0o640)).unwrap();
        let layout = JobLayout::new(folder.path(), "job1");
        let digest = build_home(&layout, &folder.path().join("operator")).unwrap();
        Credentials {
            folder,
            layout,
            digest,
        }
    }

    fn operator(&self) -> PathBuf {
        self.folder.path().join("operator")
    }

    fn theirs(&self) -> PathBuf {
        self.operator().join("auth.json")
    }

    fn rotate(&self) {
        fs::write(self.layout.codex_home().join("auth.json"), ROTATED).unwrap();
    }

    fn copy_back(&self) -> CopyBack {
        let place = &CODEX_CREDENTIALS;
        copy_back_credentials(&self.layout, &self.operator(), &self.digest, place).unwrap()
    }
}

/// `CredentialTest`: nothing is written, so the file keeps its inode.
#[test]
fn an_unrefreshed_copy_is_not_written_back() {
    let credentials = Credentials::new();
    let inode = || fs::metadata(credentials.theirs()).unwrap().ino();
    let before = inode();
    assert_eq!(credentials.copy_back(), CopyBack::Unchanged);
    assert_eq!(inode(), before);
}

/// `CredentialTest`: a reader that has the old file open still reads all of it.
#[test]
fn a_refreshed_copy_replaces_the_operators_atomically_with_its_mode() {
    let credentials = Credentials::new();
    let old = fs::File::open(credentials.theirs()).unwrap();
    credentials.rotate();
    assert_eq!(credentials.copy_back(), CopyBack::Copied);
    assert_eq!(std::io::read_to_string(old).unwrap(), ORIGINAL);
    assert_eq!(fs::read_to_string(credentials.theirs()).unwrap(), ROTATED);
    let mode = fs::metadata(credentials.theirs()).unwrap().mode();
    assert_eq!(mode & 0o777, 0o640);
    assert_eq!(fs::read_dir(credentials.operator()).unwrap().count(), 1);
}

/// `CredentialTest`: the comparison is made under the lock, so what another review wrote while this one
/// waited stays.
#[test]
fn a_changed_operator_file_is_never_overwritten() {
    let credentials = Credentials::new();
    credentials.rotate();
    let other = r#"{"tokens": {"refresh_token": "interactive"}}"#;
    let lock = builds_lock(credentials.folder.path(), CODEX_CREDENTIALS.lock).unwrap();
    std::thread::scope(|scope| {
        let (send, receive) = mpsc::channel();
        let credentials = &credentials;
        scope.spawn(move || send.send(credentials.copy_back()).unwrap());
        let waiting = receive.recv_timeout(Duration::from_millis(300));
        assert_eq!(waiting, Err(mpsc::RecvTimeoutError::Timeout));
        assert_eq!(fs::read_to_string(credentials.theirs()).unwrap(), ORIGINAL);
        fs::write(credentials.theirs(), other).unwrap();
        drop(lock);
        assert_eq!(receive.recv().unwrap(), CopyBack::OperatorChanged);
    });
    assert_eq!(fs::read_to_string(credentials.theirs()).unwrap(), other);
}

/// The lock is held from the comparison to the write: of several reviews that refreshed the same
/// credentials at the same time, one brings them back, and the others leave its file alone.
#[test]
fn of_copies_back_at_the_same_time_only_one_is_made() {
    const REVIEWS: usize = 8;
    for _ in 0..20 {
        let folder = Folder::new();
        folder.write("operator/auth.json", ORIGINAL);
        let operator = folder.path().join("operator");
        let refreshed = |n: usize| format!(r#"{{"tokens": {{"refresh_token": "{n}"}}}}"#);
        let reviews = (0..REVIEWS).map(|n| {
            let layout = JobLayout::new(folder.path(), format!("job{n}"));
            let digest = build_home(&layout, &operator).unwrap();
            fs::write(layout.codex_home().join("auth.json"), refreshed(n)).unwrap();
            (layout, digest)
        });
        let reviews: Vec<_> = reviews.collect();
        let together = Barrier::new(REVIEWS);
        let ended: Vec<CopyBack> = std::thread::scope(|scope| {
            let copy_back = |(layout, digest): &(JobLayout, String)| {
                together.wait();
                copy_back_credentials(layout, &operator, digest, &CODEX_CREDENTIALS).unwrap()
            };
            let started = reviews
                .iter()
                .map(|review| scope.spawn(move || copy_back(review)));
            let started: Vec<_> = started.collect();
            started.into_iter().map(|it| it.join().unwrap()).collect()
        });
        let copied = |end: &CopyBack| *end == CopyBack::Copied;
        assert_eq!(
            ended.iter().filter(|end| copied(end)).count(),
            1,
            "{ended:?}"
        );
        let rest = ended.iter().filter(|end| !copied(end));
        assert!(
            rest.clone().all(|end| *end == CopyBack::OperatorChanged),
            "{ended:?}"
        );
        let kept = refreshed(ended.iter().position(copied).unwrap());
        assert_eq!(
            fs::read_to_string(operator.join("auth.json")).unwrap(),
            kept
        );
    }
}
