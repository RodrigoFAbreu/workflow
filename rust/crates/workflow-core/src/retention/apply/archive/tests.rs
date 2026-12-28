//! `RetentionArchive` of `workflow_state_completion_obligations_test.py`: the failures and changes
//! injected in the middle of an `archive` run. The codes, texts and orders expected here are what
//! `workflow_retention.py` answers in the same situation; each test names the Python test.
//!
//! The faults come from `with_probe` (the checkpoints the parity cases use too) and three
//! test-only hooks: `STAT_FAULT`, `BEFORE_SYNC` and `AFTER_READLINK`. No test depends on
//! permission bits, so all of them hold as root.

use std::collections::BTreeMap;
use std::os::unix::fs::symlink;
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::Duration;

use super::super::super::{build_report, ReportOptions};
use super::*;
use crate::forge::{Forge, GhLocation, GhRunner, SystemEnviron};
use crate::git::{SystemGit, Timeout};
use crate::retention_archive::{ReadlinkHook, AFTER_READLINK};
use crate::temp::SystemTempRoot;
use crate::testdir::TestDir;

/// 2026-11-01T12:00:00Z in microseconds, `_RR_NOW`.
const NOW: i64 = 1_793_534_400_000_000;
const RETRY: &str = "run it again when nothing writes to the review folder";
const NO_READ: &str = "grant read access to the review folder, then run it again; the engine does not act from a partial view";
const REPACK: &str = "nothing was placed; run it again when nothing writes to the review folder";
const EIO: i32 = 5;
const ENOSPC: i32 = 28;

type Refused = (String, String, String);

fn refused(code: &str, message: impl Into<String>, step: impl Into<String>) -> Refused {
    (code.into(), message.into(), step.into())
}

/// `gh` answers one merged pull request for every commit.
struct Merged;

impl GhRunner for Merged {
    fn run(&self, argv: &[Value], _: Timeout) -> Result<String, PythonError> {
        Ok(if argv[1] == "pr" {
            json!([{"number": 7, "url": "https://github.com/acme/widgets/pull/7",
                    "state": "MERGED", "headRefOid": "a".repeat(40)}])
            .to_string()
        } else {
            r#"{"isInOrganization":false}"#.into()
        })
    }
}

/// `_RA`: a real repository whose items `w00` to `w06` are merged (`w04` to `w06` are kept as
/// recent), an archive root holding an empty `widgets`, and a directory outside both.
struct Repo {
    base: TestDir,
}

fn run(dir: &Path, program: &str, args: &[&str]) -> Vec<u8> {
    let out = Command::new(program)
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{program} {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

impl Repo {
    fn new(tag: &str) -> Self {
        let repo = Repo {
            base: TestDir::new(tag),
        };
        let mut items = serde_json::Map::new();
        for n in 0..7 {
            items.insert(
                format!("w{n:02}"),
                json!({"phase": "MILESTONE_COMPLETE", "parent_work_item_id": null,
                    "last_transition": format!("2026-09-{:02}T00:00:00Z", n + 1),
                    "reviewed_implementation_head": format!("{n:040x}")}),
            );
        }
        let state = repo.root().join("docs/ai-workflow/WORKFLOW_STATE.json");
        fs::create_dir_all(state.parent().unwrap()).unwrap();
        fs::write(state, json!({ "work_items": items }).to_string()).unwrap();
        fs::create_dir_all(repo.adir()).unwrap();
        fs::create_dir_all(repo.outside().join("tree")).unwrap();
        fs::write(repo.outside().join("sentinel"), "SENTINEL-OUTSIDE").unwrap();
        fs::write(repo.outside().join("tree/inner"), "SENTINEL inner").unwrap();
        run(&repo.root(), "git", &["init", "-q"]);
        let origin = "https://github.com/acme/widgets.git";
        run(&repo.root(), "git", &["remote", "add", "origin", origin]);
        repo
    }

    /// With the review folder of `w00`.
    fn with_folder(tag: &str) -> Self {
        let repo = Repo::new(tag);
        repo.folder("w00");
        repo
    }

    fn root(&self) -> PathBuf {
        self.base.join("repo")
    }

    fn archives(&self) -> PathBuf {
        self.base.join("archives")
    }

    fn adir(&self) -> PathBuf {
        self.archives().join("widgets")
    }

    fn outside(&self) -> PathBuf {
        self.base.join("outside")
    }

    fn review(&self, id: &str) -> PathBuf {
        self.root().join(".ai-review").join(id)
    }

    /// `_RA.folder`: files, nested directories, an empty one, a link to a file and one to a
    /// directory outside the tree.
    fn folder(&self, id: &str) -> PathBuf {
        let folder = self.review(id);
        fs::create_dir_all(folder.join("sub/deeper")).unwrap();
        fs::create_dir_all(folder.join("empty")).unwrap();
        fs::write(folder.join("a.txt"), format!("hello {id}\n")).unwrap();
        fs::write(folder.join("sub/b.txt"), "bbb\n").unwrap();
        fs::write(folder.join("sub/deeper/c.bin"), "c".repeat(3000)).unwrap();
        symlink("a.txt", folder.join("ln")).unwrap();
        symlink(self.outside().join("tree"), folder.join("dirlink")).unwrap();
        folder
    }

    fn with_context<T>(&self, body: impl FnOnce(&ReportContext<'_>) -> T) -> T {
        let resolve = |_: &Path| {
            Ok(GhLocation {
                path: "/usr/bin/gh".into(),
                sha256: "0".repeat(64),
            })
        };
        body(&ReportContext {
            forge: Forge {
                git: &SystemGit::default(),
                temp: &SystemTempRoot,
                environ: &SystemEnviron,
            },
            run: &Merged,
            resolve: Some(&resolve),
            platform_ok: true,
        })
    }

    fn archive_with(
        &self,
        id: &str,
        apply: bool,
        archive_root: &Path,
        zstd: Option<&Path>,
    ) -> Result<Value, Refused> {
        let result = self.with_context(|context| {
            archive_item_with_warning(
                context,
                &self.root(),
                id,
                &ApplyOptions {
                    archive_root,
                    now: NOW,
                    apply,
                    zstd: zstd.map(Path::as_os_str),
                },
                |warning| panic!("the undo warned: {warning}"),
            )
        });
        result.map_err(|error| match error {
            ReportError::Refused(e) => (e.code, e.message, e.next_step),
            ReportError::Python(e) => panic!("not a refusal: {e:?}"),
        })
    }

    fn archive(&self, id: &str, apply: bool) -> Result<Value, Refused> {
        self.archive_with(id, apply, &self.archives(), None)
    }

    fn report(&self) -> Value {
        self.with_context(|context| {
            build_report(
                context,
                &self.root(),
                &ReportOptions {
                    archive_root: &self.archives(),
                    ttl_days: DEFAULT_TTL_DAYS,
                    now: NOW,
                    review_root: None,
                },
            )
        })
        .unwrap()
    }

    fn snap(&self) -> Snapshot {
        snapshot(&self.base)
    }

    /// The descriptors of this process that are open below the fixture. Other tests of the
    /// binary run in other threads, so a count of every descriptor would not be stable.
    fn open_descriptors(&self) -> Vec<PathBuf> {
        fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| fs::read_link(entry.ok()?.path()).ok())
            .filter(|path| path.starts_with(&*self.base))
            .collect()
    }

    /// The run answers `expected`, changes nothing below the fixture and keeps no descriptor.
    fn refuses_unchanged(&self, apply: bool, expected: Refused, what: &str) {
        let before = self.snap();
        assert_eq!(self.archive("w00", apply), Err(expected), "{what}");
        assert_eq!(self.snap(), before, "{what}");
        assert_eq!(self.open_descriptors(), Vec::<PathBuf>::new(), "{what}");
    }

    /// Nothing was left behind, the lock included: the same item archives.
    fn archives_now(&self) {
        let result = self.archive("w00", true).unwrap();
        assert_eq!(result["result"]["archived"], true);
    }
}

type Snapshot = BTreeMap<PathBuf, (u32, Vec<u8>)>;

/// Path, mode (the kind included) and content or link target of everything below `root`, but not
/// Git's own files.
fn snapshot(root: &Path) -> Snapshot {
    fn walk(dir: &Path, seen: &mut Snapshot) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.ends_with(".git") {
                continue;
            }
            let info = fs::symlink_metadata(&path).unwrap();
            let content = if info.is_symlink() {
                fs::read_link(&path).unwrap().into_os_string().into_vec()
            } else if info.is_file() {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            seen.insert(path.clone(), (info.mode(), content));
            if info.is_dir() {
                walk(&path, seen);
            }
        }
    }
    let mut seen = Snapshot::new();
    walk(root, &mut seen);
    seen
}

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Runs `body` with a hook installed in `slot`, and removes the hook also when `body` panics.
fn hooked<H: 'static, T>(
    slot: &'static std::thread::LocalKey<RefCell<Option<H>>>,
    hook: H,
    body: impl FnOnce() -> T,
) -> T {
    struct Clear<H: 'static>(&'static std::thread::LocalKey<RefCell<Option<H>>>);
    impl<H: 'static> Drop for Clear<H> {
        fn drop(&mut self) {
            self.0.with(|slot| slot.replace(None));
        }
    }
    slot.with(|slot| assert!(slot.replace(Some(hook)).is_none()));
    let _clear = Clear(slot);
    body()
}

/// Runs `body`; at the `nth` `readlink` of `name` calls `action`, whose error the call answers.
/// A run reads each link in its scan (1), in the pack (2) and in the scan after the pack (3).
/// The second value is how many times the link was read.
fn at_readlink<T>(
    name: &'static str,
    nth: usize,
    mut action: impl FnMut() -> io::Result<()> + 'static,
    body: impl FnOnce() -> T,
) -> (T, usize) {
    let count = Rc::new(RefCell::new(0));
    let seen = Rc::clone(&count);
    let hook: ReadlinkHook = Box::new(move |entry| {
        if entry != name {
            return Ok(());
        }
        *seen.borrow_mut() += 1;
        if *seen.borrow() == nth {
            return action();
        }
        Ok(())
    });
    let result = hooked(&AFTER_READLINK, hook, body);
    let count = *count.borrow();
    (result, count)
}

fn failing(errno: i32) -> impl FnMut() -> io::Result<()> {
    move || Err(io::Error::from_raw_os_error(errno))
}

/// `test_w37_t2`.
#[test]
fn an_unreadable_link_in_the_scan_refuses_with_nothing_written() {
    let repo = Repo::with_folder("ra-scan-link");
    let changed = "ln changed while it was read (No such file or directory)";
    for apply in [false, true] {
        for (errno, expected) in [
            (
                13,
                refused(
                    "unreadable",
                    "ln cannot be read (Permission denied)",
                    NO_READ,
                ),
            ),
            (2, refused("folder_changed", changed, RETRY)),
        ] {
            let ((), reads) = at_readlink("ln", 1, failing(errno), || {
                repo.refuses_unchanged(apply, expected, "the first scan");
            });
            assert_eq!(reads, 1);
        }
    }
    // the scan after the pack: the temporary is undone and the lock was never taken
    let ((), reads) = at_readlink("ln", 3, failing(EIO), || {
        let expected = refused(
            "unreadable",
            "ln cannot be read (Input/output error)",
            NO_READ,
        );
        repo.refuses_unchanged(true, expected, "the second scan");
    });
    assert_eq!(reads, 3);
    repo.archives_now();
}

/// `test_w37_t3`.
#[test]
fn an_unreadable_link_in_the_pack_is_not_a_failed_pack() {
    let repo = Repo::with_folder("ra-pack-link");
    let changed = "ln changed while it was read (No such file or directory)";
    for (errno, expected) in [
        (
            EIO,
            refused(
                "unreadable",
                "ln cannot be read (Input/output error)",
                NO_READ,
            ),
        ),
        (2, refused("folder_changed", changed, RETRY)),
    ] {
        let ((), reads) = at_readlink("ln", 2, failing(errno), || {
            repo.refuses_unchanged(true, expected, "the pack");
        });
        assert_eq!(reads, 2);
    }
    repo.archives_now();
}

/// Runs `body` while the `nth` examination of `name` and every later one fail with `errno`; the
/// second value is how many there were.
fn stat_fails<T>(
    name: &'static str,
    nth: usize,
    errno: i32,
    body: impl FnOnce() -> T,
) -> (T, usize) {
    let count = Rc::new(RefCell::new(0));
    let seen = Rc::clone(&count);
    let hook: StatHook = Box::new(move |entry| {
        if entry != name {
            return None;
        }
        *seen.borrow_mut() += 1;
        (*seen.borrow() >= nth).then_some(errno)
    });
    let result = hooked(&STAT_FAULT, hook, body);
    let count = *count.borrow();
    (result, count)
}

fn unexaminable(path: &Path, detail: &str, after: &str) -> Refused {
    let path = path.display();
    refused(
        "unreadable",
        format!("{path} cannot be examined: {detail}"),
        format!("check the permissions of {path} and of the directory that holds it; {after}"),
    )
}

/// `test_w33_t1`.
#[test]
fn a_stat_error_of_the_archive_or_the_temporary_never_reads_as_absent() {
    let repo = Repo::with_folder("ra-stat");
    repo.folder("w01");
    repo.archive("w01", true).unwrap();
    let archive = "w00.tar.zst";
    for (name, errno, detail) in [
        (archive, 13, "EACCES Permission denied"),
        (archive, 40, "ELOOP Too many levels of symbolic links"),
        (archive, EIO, "EIO Input/output error"),
        (".w00.partial", 13, "EACCES Permission denied"),
    ] {
        for apply in [false, true] {
            let expected = unexaminable(&repo.adir().join(name), detail, NOTHING);
            stat_fails(name, 1, errno, || {
                repo.refuses_unchanged(apply, expected, name);
            });
        }
    }
    // under the lock, once the temporary is written and verified
    let undone =
        "nothing was archived; the temporary and the directories this run created were removed";
    let expected = unexaminable(&repo.adir().join(archive), "EIO Input/output error", undone);
    let ((), calls) = stat_fails(archive, 2, EIO, || {
        repo.refuses_unchanged(true, expected, "under the lock");
    });
    assert_eq!(calls, 2);
    repo.archives_now();

    // with no archive directory only the call under the lock is made, and the undo removes the
    // directory this run created
    let repo = Repo::with_folder("ra-stat-new");
    fs::remove_dir(repo.adir()).unwrap();
    let detail = "EACCES Permission denied";
    let expected = unexaminable(&repo.adir().join(archive), detail, undone);
    let ((), calls) = stat_fails(archive, 1, 13, || {
        repo.refuses_unchanged(true, expected, "no archive directory");
    });
    assert_eq!(calls, 1);
    assert!(!repo.adir().exists());
    repo.archives_now();
}

/// `test_w33_t9`.
#[test]
fn the_stat_helper_answers_none_only_for_an_absent_entry() {
    let root = TestDir::new("ra-lstat");
    fs::write(root.join("here"), "x").unwrap();
    let dir = File::open(&*root).unwrap();
    let shown = Path::new("/p/here");
    assert!(lstat_raw(&dir, "gone").unwrap().is_none());
    assert!(
        lstat_at(&dir, "gone", Path::new("/p/gone"), "unreadable", NOTHING)
            .unwrap()
            .is_none()
    );
    assert_eq!(lstat_raw(&dir, "here").unwrap().unwrap().size(), 1);
    let found = lstat_at(&dir, "here", shown, "unreadable", NOTHING).unwrap();
    assert_eq!(found.unwrap().size(), 1);
    for (errno, detail) in [
        (13, "EACCES Permission denied"),
        (40, "ELOOP Too many levels of symbolic links"),
        (36, "ENAMETOOLONG File name too long"),
        (EIO, "EIO Input/output error"),
        (20, "ENOTDIR Not a directory"),
    ] {
        let fails = |_: PathBuf| Err(io::Error::from_raw_os_error(errno));
        for (code, after) in [("unreadable", NOTHING), ("restore_failed", "it stays")] {
            let error = lstat_at_with(&dir, "here", shown, code, after, fails).unwrap_err();
            let Failure::Report(ReportError::Refused(error)) = error else {
                panic!("not a refusal: {error:?}");
            };
            let (_, message, step) = unexaminable(shown, detail, after);
            assert_eq!(
                (error.code.as_str(), error.message, error.next_step),
                (code, message, step)
            );
        }
        let raw = lstat_raw_with(&dir, "here", fails).unwrap_err();
        assert_eq!(raw.raw_os_error(), Some(errno));
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    Add,
    SameSize,
    Remove,
}

impl Change {
    /// The change-time of a file moves in ticks: the same-size rewrite is repeated until the file
    /// shows another one, so the change is always visible.
    fn make(self, folder: &Path) {
        let file = folder.join("a.txt");
        match self {
            Self::Add => fs::write(folder.join("added.txt"), "new").unwrap(),
            Self::Remove => fs::remove_file(file).unwrap(),
            Self::SameSize => {
                let before = fs::metadata(&file).unwrap();
                let ctime = |info: &Metadata| (info.ctime(), info.ctime_nsec());
                loop {
                    fs::write(&file, "HELLO W00\n").unwrap();
                    let times = fs::FileTimes::new().set_modified(before.modified().unwrap());
                    let open = fs::OpenOptions::new().write(true).open(&file).unwrap();
                    open.set_times(times).unwrap();
                    let after = fs::metadata(&file).unwrap();
                    assert_eq!(after.size(), before.size());
                    assert_eq!(after.modified().unwrap(), before.modified().unwrap());
                    if ctime(&after) != ctime(&before) {
                        break;
                    }
                }
            }
        }
    }
}

/// `test_a11`: a change before the file is opened, after it was read and after the verification,
/// each one an added file, a change that keeps the size and the modification time, and a removal.
#[test]
fn a_folder_that_moves_while_it_is_read_is_never_placed() {
    let repacked = || {
        refused(
            "folder_changed",
            "the review folder changed while it was packed",
            REPACK,
        )
    };
    for moment in ["before the open", "after the read", "after verification"] {
        for change in [Change::Add, Change::SameSize, Change::Remove] {
            let what = format!("{moment}, {change:?}");
            let repo = Repo::with_folder("ra-moves");
            let folder = repo.review("w00");
            // the pack lists a directory, then takes its links and files in the order of their
            // names: this link comes before `a.txt`, `ln` after it
            symlink("a.txt", folder.join("0ln")).unwrap();
            let expected = match (moment, change) {
                ("before the open", Change::SameSize) => refused(
                    "folder_changed",
                    "a.txt changed after the folder was listed",
                    RETRY,
                ),
                ("before the open", Change::Remove) => refused(
                    "folder_changed",
                    "a.txt changed while the folder was read (No such file or directory)",
                    RETRY,
                ),
                _ => repacked(),
            };
            let after = Rc::new(RefCell::new(None));
            let moved = {
                let (folder, after) = (folder.clone(), Rc::clone(&after));
                move || {
                    if after.borrow().is_none() {
                        change.make(&folder);
                        *after.borrow_mut() = Some(snapshot(&folder));
                    }
                }
            };
            let run = || repo.archive("w00", true);
            let result = if moment == "after verification" {
                let probe = move |step: &str| {
                    if step == "archive.rescan" {
                        moved();
                    }
                    Ok(())
                };
                with_probe(Box::new(probe), run)
            } else {
                let link = if moment == "before the open" {
                    "0ln"
                } else {
                    "ln"
                };
                let action = move || {
                    moved();
                    Ok(())
                };
                at_readlink(link, 2, action, run).0
            };
            assert_eq!(result, Err(expected), "{what}");
            assert_eq!(names(&repo.adir()), Vec::<String>::new(), "{what}");
            // the engine itself changed nothing in the folder
            assert_eq!(Some(snapshot(&folder)), after.take(), "{what}");
        }
    }
}

/// `test_a12_a_file_replaced_by_a_symlink_after_the_walk_is_opened_with_no_follow`. A followed
/// link would give the file's size as the difference ("changed after the folder was listed").
#[test]
fn a_file_replaced_by_a_link_after_the_listing_is_not_followed() {
    let repo = Repo::with_folder("ra-file-link");
    let file = repo.review("w00").join("a.txt");
    symlink("a.txt", repo.review("w00").join("0ln")).unwrap();
    // same size as the file it replaces: only the open itself can refuse the link
    fs::write(repo.outside().join("sentinel"), "SENTINEL-\n").unwrap();
    let sentinel = repo.outside().join("sentinel");
    let action = move || {
        fs::remove_file(&file)?;
        symlink(&sentinel, &file)
    };
    let (result, reads) = at_readlink("0ln", 2, action, || repo.archive("w00", true));
    assert_eq!(
        result,
        Err(refused(
            "folder_changed",
            "a.txt changed while the folder was read (Too many levels of symbolic links)",
            RETRY
        ))
    );
    assert_eq!(reads, 2);
    assert_eq!(names(&repo.adir()), Vec::<String>::new());
}

fn unsafe_directory(path: &Path) -> Refused {
    let path = path.display();
    refused(
        "archive_dir_unsafe",
        format!("{path} is a symlink or not a directory"),
        format!("replace {path} by a real directory, or choose another --archive-root"),
    )
}

/// `test_a12_the_archive_directory_swapped_for_a_link_before_its_open_is_not_followed`, and the
/// apply half of the swapped ancestor of `test_a13_the_chain_walk`: the swap happens after the
/// selection opened the chain, before the run opens it again.
#[test]
fn a_directory_of_the_chain_swapped_for_a_link_is_not_followed() {
    for ancestor in [false, true] {
        let repo = Repo::with_folder("ra-chain-swap");
        let swapped = if ancestor {
            repo.archives()
        } else {
            repo.adir()
        };
        let moved = repo.base.join("moved");
        let target = if ancestor {
            moved.clone()
        } else {
            repo.outside().join("tree")
        };
        let outside = snapshot(&repo.outside());
        let (from, to) = (swapped.clone(), moved.clone());
        let action = move || {
            fs::rename(&from, &to)?;
            symlink(&target, &from)
        };
        let (result, reads) = at_readlink("ln", 1, action, || repo.archive("w00", true));
        assert_eq!(result, Err(unsafe_directory(&swapped)));
        assert_eq!(reads, 1);
        assert_eq!(snapshot(&repo.outside()), outside);
        let kept = if ancestor {
            moved.join("widgets")
        } else {
            moved
        };
        assert_eq!(names(&kept), Vec::<String>::new());
    }
}

/// The dry-run half of the swapped ancestor of `test_a13_the_chain_walk`: the chain is walked on
/// the resolved path, so a component that is a link by then was swapped after the resolution.
#[test]
fn the_chain_walk_refuses_a_component_that_became_a_link_in_both_modes() {
    let root = TestDir::new("ra-chain-walk");
    fs::create_dir_all(root.join("moved/root")).unwrap();
    symlink("moved", root.join("swap")).unwrap();
    let before = snapshot(&root);
    for apply in [false, true] {
        let mut created = Vec::new();
        let path = root.join("swap/root/widgets");
        let error = walk_chain(&path, &mut Vec::new(), apply.then_some(&mut created)).unwrap_err();
        let Failure::Report(ReportError::Refused(error)) = error else {
            panic!("not a refusal: {error:?}");
        };
        assert_eq!(
            (error.code, error.message, error.next_step),
            unsafe_directory(&root.join("swap"))
        );
        assert!(created.is_empty());
        assert_eq!(snapshot(&root), before);
    }
}

/// `test_a15_the_substitutions_made_after_the_selection_are_refused_by_the_open_itself`.
#[test]
fn an_index_made_unsafe_after_the_selection_is_refused_by_its_open() {
    let not_ordinary = "index.jsonl is a symlink, a directory or not an ordinary file";
    let not_one_link = "index.jsonl is not an ordinary file with exactly one link";
    for (variant, message) in [
        ("link outside", not_ordinary),
        ("link into the repository", not_ordinary),
        ("hard link", not_one_link),
        ("directory", not_ordinary),
        ("FIFO", not_one_link),
    ] {
        let repo = Repo::with_folder("ra-index-swap");
        let index = repo.adir().join(INDEX);
        let own = "{\"work_item_id\": \"w02\"}\n";
        let foreign = "{\"work_item_id\": \"elsewhere\"}\n";
        fs::write(&index, own).unwrap();
        let outside = repo.outside().join("other.jsonl");
        let inside = repo.root().join("tracked.jsonl");
        fs::write(&outside, foreign).unwrap();
        fs::write(&inside, foreign).unwrap();
        let shared = repo.outside().join("shared.jsonl");
        let fired = Rc::new(RefCell::new(0));
        let probe = {
            let (fired, index) = (Rc::clone(&fired), index.clone());
            let (outside, inside, shared) = (outside.clone(), inside.clone(), shared.clone());
            move |step: &str| {
                if step != "index.open" {
                    return Ok(());
                }
                *fired.borrow_mut() += 1;
                if variant == "hard link" {
                    return fs::hard_link(&index, &shared);
                }
                fs::remove_file(&index)?;
                match variant {
                    "link outside" => symlink(&outside, &index),
                    "link into the repository" => symlink(&inside, &index),
                    "directory" => fs::create_dir(&index),
                    _ => {
                        run(index.parent().unwrap(), "mkfifo", &["--", INDEX]);
                        Ok(())
                    }
                }
            }
        };
        let result = with_probe(Box::new(probe), || repo.archive("w00", true));
        let step = "replace index.jsonl by an ordinary file with one link, by hand; the engine never follows or rewrites it";
        assert_eq!(
            result,
            Err(refused("index_unsafe", message, step)),
            "{variant}"
        );
        assert_eq!(*fired.borrow(), 1, "{variant}");
        assert_eq!(names(&repo.adir()), [INDEX], "{variant}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), foreign, "{variant}");
        assert_eq!(fs::read_to_string(&inside).unwrap(), foreign, "{variant}");
        if variant == "hard link" {
            assert_eq!(fs::read_to_string(&shared).unwrap(), own);
        }
    }
}

/// `test_a14`: the first run waits at its append until the second was answered, then fails.
#[test]
fn two_runs_of_one_archive_directory_share_the_index_safely() {
    for pre_existing in [true, false] {
        let repo = Repo::with_folder("ra-two-runs");
        repo.folder("w01");
        let index = repo.adir().join(INDEX);
        let other = "{\"work_item_id\": \"w02\"}\n";
        if pre_existing {
            fs::write(&index, other).unwrap();
        }
        let (at_append, reached) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let limit = Duration::from_secs(60);
        std::thread::scope(|scope| {
            let repo = &repo;
            let first = scope.spawn(move || {
                let probe = move |step: &str| {
                    if step != "index.write" {
                        return Ok(());
                    }
                    at_append.send(()).unwrap();
                    released.recv_timeout(limit).unwrap();
                    Err(io::Error::from_raw_os_error(ENOSPC))
                };
                with_probe(Box::new(probe), || repo.archive("w00", true))
            });
            reached.recv_timeout(limit).unwrap();
            let second = repo.archive("w01", true);
            release.send(()).unwrap();
            assert_eq!(
                second,
                Err(refused(
                    "archive_busy",
                    "another `archive` run holds this repository's archive directory",
                    "wait for it to finish, then run it again"
                ))
            );
            assert_eq!(
                first.join().unwrap(),
                Err(refused(
                    "index_failed",
                    "index.jsonl could not be appended to: No space left on device",
                    "check the free space, then run it again; nothing was kept"
                ))
            );
        });
        // both undid their own files only
        if pre_existing {
            assert_eq!(names(&repo.adir()), [INDEX]);
            assert_eq!(fs::read_to_string(&index).unwrap(), other);
        } else {
            assert_eq!(names(&repo.adir()), Vec::<String>::new());
        }
        // one after the other both succeed and no earlier line is lost
        repo.archive("w00", true).unwrap();
        repo.archive("w01", true).unwrap();
        let text = fs::read_to_string(&index).unwrap();
        assert!(!pre_existing || text.starts_with(other));
        let ids: Vec<String> = text
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .map(|line| line["work_item_id"].as_str().unwrap().to_owned())
            .collect();
        let mut expected = vec!["w00", "w01"];
        if pre_existing {
            expected.insert(0, "w02");
        }
        assert_eq!(ids, expected);
    }
}

type Event = (&'static str, PathBuf);

/// `_order`: an `--apply` run that records its durability events in order, with the descriptor
/// each sync was given. `fault` answers the errno of the nth event of a kind, if it fails.
/// `at_mkdir` runs before each directory is made.
fn ordered(
    repo: &Repo,
    archive_root: &Path,
    fault: impl Fn(&str, usize) -> Option<i32> + 'static,
    at_mkdir: impl Fn(usize) + 'static,
) -> (Result<Value, Refused>, Vec<Event>) {
    let events: Rc<RefCell<Vec<Event>>> = Rc::default();
    let synced = Rc::clone(&events);
    let on_sync: SyncHook = Box::new(move |file| {
        let path = fs::read_link(fd_path(file)).unwrap();
        synced.borrow_mut().push(("fsync", path));
    });
    let seen = Rc::clone(&events);
    let probe = move |step: &str| {
        let kind = match step {
            "chain.mkdir" => "mkdir",
            "archive.link" => "link",
            "partial.unlink" => "unlink",
            "index.write" => "append",
            _ if step.contains("sync") => "fsync",
            _ => return Ok(()),
        };
        // `sync` was already recorded, with its descriptor
        if kind != "fsync" {
            seen.borrow_mut().push((kind, PathBuf::new()));
        }
        let nth = seen.borrow().iter().filter(|e| e.0 == kind).count();
        if kind == "mkdir" {
            at_mkdir(nth);
        }
        fault(kind, nth).map_or(Ok(()), |errno| Err(io::Error::from_raw_os_error(errno)))
    };
    let result = hooked(&BEFORE_SYNC, on_sync, || {
        with_probe(Box::new(probe), || {
            repo.archive_with("w00", true, archive_root, None)
        })
    });
    let events = events.take();
    (result, events)
}

/// The directories from `/` down to `path`.
fn chain_of(path: &Path) -> Vec<PathBuf> {
    let mut chain: Vec<_> = path.ancestors().map(Path::to_owned).collect();
    chain.reverse();
    chain
}

/// The whole order of a run that creates its index: each directory of the chain is synced before
/// its parent, from the root down, then the temporary, before it is linked; the archive's name is
/// durable before the index names it, and the index before the run counts as archived.
fn durable_order(adir: &Path, mkdirs: usize) -> Vec<Event> {
    let mut expected = vec![("mkdir", PathBuf::new()); mkdirs];
    for pair in chain_of(adir).windows(2) {
        expected.push(("fsync", pair[1].clone()));
        expected.push(("fsync", pair[0].clone()));
    }
    expected.extend([
        ("fsync", adir.join(".w00.partial")),
        ("link", PathBuf::new()),
        ("unlink", PathBuf::new()),
        ("fsync", adir.to_owned()),
        ("append", PathBuf::new()),
        ("fsync", adir.join(INDEX)),
        ("fsync", adir.to_owned()),
    ]);
    expected
}

fn no_fault(_: &str, _: usize) -> Option<i32> {
    None
}

/// `test_a16_everything_new_is_durable_before_the_run_counts_as_archived`.
#[test]
fn everything_new_is_durable_before_the_run_counts_as_archived() {
    let repo = Repo::with_folder("ra-durable");
    let fresh = |name: &str| {
        let dir = fs::canonicalize(&*repo.base).unwrap().join(name);
        fs::create_dir(&dir).unwrap();
        dir
    };
    let base = fresh("ordered");
    let adir = base.join("a/b/widgets");
    let (result, events) = ordered(&repo, &base.join("a/b"), no_fault, |_| {});
    result.unwrap();
    assert_eq!(events, durable_order(&adir, 3));
    let syncs: Vec<_> = events.iter().filter(|e| e.0 == "fsync").collect();

    // a failure of any sync leaves nothing this run created
    for k in 1..=syncs.len() {
        let base = fresh(&format!("sync-{k}"));
        let fault = move |kind: &str, nth| (kind == "fsync" && nth == k).then_some(EIO);
        let (result, events) = ordered(&repo, &base.join("a/b"), fault, |_| {});
        let from_end = syncs.len() - k;
        let (code, what) = match from_end {
            0 => ("index_failed", "the archive directory".to_owned()),
            1 => ("index_failed", INDEX.to_owned()),
            2 => ("place_failed", "the archive directory".to_owned()),
            3 => ("place_failed", ".w00.partial".to_owned()),
            _ if k % 2 == 1 => {
                let adir = base.join("a/b/widgets");
                ("place_failed", format!("the directory {}", adir.display()))
            }
            _ => ("place_failed", "its parent directory".to_owned()),
        };
        assert_eq!(
            result,
            Err(refused(
                code,
                format!("{what} could not be made durable: Input/output error"),
                "check the file system and free space; nothing was kept"
            )),
            "sync {k}"
        );
        assert_eq!(events.iter().filter(|e| e.0 == "fsync").count(), k);
        assert_eq!(names(&base), Vec::<String>::new(), "sync {k}");
    }
    for (j, shown) in [(1, "a"), (2, "a/b"), (3, "a/b/widgets")] {
        let base = fresh(&format!("mkdir-{j}"));
        let fault = move |kind: &str, nth| (kind == "mkdir" && nth == j).then_some(EIO);
        let (result, _) = ordered(&repo, &base.join("a/b"), fault, |_| {});
        assert_eq!(
            result,
            Err(refused(
                "place_failed",
                format!(
                    "{} cannot be created: Input/output error",
                    base.join(shown).display()
                ),
                "check the permissions and free space of the archive root"
            ))
        );
        assert_eq!(names(&base), Vec::<String>::new(), "mkdir {j}");
    }
}

/// `test_a16_a_hierarchy_another_run_made_is_made_durable_by_this_one`.
#[test]
fn a_hierarchy_another_run_made_is_made_durable_by_this_one() {
    let repo = Repo::with_folder("ra-adopted");
    for adopted in [true, false] {
        let fresh = |name: String| {
            let dir = fs::canonicalize(&*repo.base)
                .unwrap()
                .join(format!("{adopted}-{name}"));
            fs::create_dir(&dir).unwrap();
            if !adopted {
                fs::create_dir_all(dir.join("a/b/widgets")).unwrap();
            }
            dir
        };
        // another run makes `b` between this run's failed open and its own mkdir
        let other_run = |base: &Path| {
            let theirs = base.join("a/b");
            move |nth| {
                if adopted && nth == 2 {
                    fs::create_dir(&theirs).unwrap();
                }
            }
        };
        let base = fresh("ordered".into());
        let adir = base.join("a/b/widgets");
        let (result, events) = ordered(&repo, &base.join("a/b"), no_fault, other_run(&base));
        result.unwrap();
        assert_eq!(events, durable_order(&adir, if adopted { 3 } else { 0 }));

        for k in 1..=2 * (chain_of(&adir).len() - 1) {
            let base = fresh(format!("sync-{k}"));
            let fault = move |kind: &str, nth| (kind == "fsync" && nth == k).then_some(EIO);
            let (result, _) = ordered(&repo, &base.join("a/b"), fault, other_run(&base));
            assert_eq!(result.unwrap_err().0, "place_failed", "{adopted}, sync {k}");
            // what this run did not create stays, and nothing else
            let theirs = base.join("a/b");
            let left = if adopted { vec![] } else { vec!["widgets"] };
            assert_eq!(names(&theirs), left, "{adopted}, sync {k}");
            if !adopted {
                assert_eq!(names(&theirs.join("widgets")), Vec::<String>::new());
            }
        }
    }
}

/// `test_a2`, `test_a3` and `test_a12_a_directory_link_inside_the_folder_is_packed_as_a_link`.
#[test]
fn apply_archives_the_folder_exactly_and_keeps_the_time_of_the_temporary() {
    let repo = Repo::with_folder("ra-exact");
    let before = repo.snap();
    let mtime = Rc::new(RefCell::new(None));
    let probe = {
        let (mtime, partial) = (Rc::clone(&mtime), repo.adir().join(".w00.partial"));
        move |step: &str| {
            if step == "archive.link" {
                *mtime.borrow_mut() = Some(fs::metadata(&partial)?.modified()?);
            }
            Ok(())
        }
    };
    let result = with_probe(Box::new(probe), || repo.archive("w00", true)).unwrap();
    let archive = repo.adir().join("w00.tar.zst");
    let info = fs::metadata(&archive).unwrap();
    assert_eq!(Some(info.modified().unwrap()), mtime.take());

    let mut after = repo.snap();
    assert_eq!(names(&repo.adir()), [INDEX, "w00.tar.zst"]);
    after.remove(&archive).unwrap();
    let (index_mode, index) = after.remove(&repo.adir().join(INDEX)).unwrap();
    assert_eq!(after, before);
    assert_eq!(index_mode & 0o777, 0o600);
    let line = format!(
        "{{\"archived_at\": \"2026-11-01T12:00:00Z\", \"bytes\": {}, \"files\": 3, \
         \"pull_request\": {{\"number\": 7, \"url\": \"https://github.com/acme/widgets/pull/7\"}}, \
         \"work_item_id\": \"w00\"}}\n",
        info.size()
    );
    assert_eq!(String::from_utf8(index).unwrap(), line);
    assert_eq!(result["result"]["bytes"], info.size());

    let raw = run(&repo.adir(), "zstd", &["-dc", "w00.tar.zst"]);
    assert!(!raw.windows(8).any(|window| window == b"SENTINEL"));
    let extracted = repo.base.join("extracted");
    fs::create_dir(&extracted).unwrap();
    fs::write(extracted.join("w00.tar"), raw).unwrap();
    let listed = run(&extracted, "tar", &["-tf", "w00.tar"]);
    assert_eq!(
        String::from_utf8(listed).unwrap(),
        "w00/\nw00/a.txt\nw00/dirlink\nw00/ln\nw00/empty/\nw00/sub/\nw00/sub/b.txt\n\
         w00/sub/deeper/\nw00/sub/deeper/c.bin\n"
    );
    run(&extracted, "tar", &["-xpf", "w00.tar"]);
    assert_eq!(
        snapshot(&extracted.join("w00"))
            .into_values()
            .collect::<Vec<_>>(),
        snapshot(&repo.review("w00"))
            .into_values()
            .collect::<Vec<_>>()
    );

    let report = repo.report();
    let row = cli_array(&report["finished"])
        .iter()
        .find(|row| row["work_item_id"] == "w00")
        .unwrap();
    assert_eq!(row["archive"]["present"], true);
    assert_eq!(row["archive"]["prunable"], false);
    assert_eq!(row["review_folder"]["present"], true);
    assert_eq!(report["archives"][0]["name"], "w00.tar.zst");

    let again = refused(
        "already_archived",
        "w00.tar.zst exists and index.jsonl has its line",
        "the item is archived; nothing to do",
    );
    repo.refuses_unchanged(true, again, "a second run");
    assert_eq!(
        fs::metadata(&archive).unwrap().modified().unwrap(),
        info.modified().unwrap()
    );
}

/// `test_a12_a_tracked_entry_at_the_folder_is_refused_and_the_report_misses_a_gitlink`.
#[test]
fn a_tracked_entry_at_or_under_the_folder_is_refused_in_a_real_index() {
    let repo = Repo::with_folder("ra-tracked");
    let git = |args: &[&str]| run(&repo.root(), "git", args);
    let tracked = |what: &str| {
        for apply in [false, true] {
            let expected = refused(
                "tracked_files",
                "Git tracks an entry at or under .ai-review/w00",
                "this command archives the untracked folder only",
            );
            repo.refuses_unchanged(apply, expected, what);
        }
    };
    let gitlink = format!("160000,{},.ai-review/w00", "1".repeat(40));
    git(&["update-index", "--add", "--cacheinfo", &gitlink]);
    // the report counts paths below the folder, so it does not see the entry
    let report = repo.report();
    let row = cli_array(&report["finished"])
        .iter()
        .find(|row| row["work_item_id"] == "w00")
        .unwrap();
    assert_eq!(row["review_folder"]["tracked_files"], 0);
    tracked("a gitlink");
    git(&["update-index", "--force-remove", ".ai-review/w00"]);
    for path in [".ai-review/w00/a.txt", ".ai-review/w00/sub/deeper/c.bin"] {
        git(&["add", "-f", path]);
        tracked(path);
        git(&["rm", "-q", "--cached", path]);
    }
    repo.archive("w00", false).unwrap();
}

/// A `zstd` of the shell commands `body`, beside a FIFO or file `pid` that they may write.
/// A child writes the script: a descriptor of this process open for writing could be inherited by
/// a fork of another test thread, and the exec would then answer "text file busy".
fn stand_in(repo: &Repo, body: &str) -> PathBuf {
    let program = repo.outside().join("zstd stand-in");
    let script = r#"printf '#!/bin/sh\n%s\n' "$2" > "$1" && chmod 755 "$1""#;
    let path = program.to_str().unwrap();
    run(&repo.outside(), "sh", &["-c", script, "sh", path, body]);
    program
}

fn gone(pid: &str) -> bool {
    // a process that was not waited for stays in `/proc`
    let pid: u32 = pid.trim().parse().unwrap();
    !Path::new("/proc").join(pid.to_string()).exists()
}

/// `test_a5_a_failed_pack_reaps_its_child`.
#[test]
fn a_failed_pack_reaps_its_child() {
    let repo = Repo::with_folder("ra-reap");
    let body = "echo $$ > \"$(dirname \"$0\")/pid\"\ncat > /dev/null\nexit 1";
    let program = stand_in(&repo, body);
    let result = repo.archive_with("w00", true, &repo.archives(), Some(&program));
    assert_eq!(
        result,
        Err(refused(
            "pack_failed",
            "zstd exited 1: ",
            "check free space and the zstd program"
        ))
    );
    assert!(gone(
        &fs::read_to_string(repo.outside().join("pid")).unwrap()
    ));
    assert_eq!(names(&repo.adir()), Vec::<String>::new());
}

/// The `finally` of `_pack_to`: a pack that ends in a refusal of the walk, while the program still
/// waits for its input, stops the program and waits for it.
#[test]
fn a_refused_pack_reaps_its_child() {
    let repo = Repo::with_folder("ra-reap-refused");
    let pipe = repo.outside().join("pid");
    run(&repo.outside(), "mkfifo", &["pid"]);
    let body = "echo $$ > \"$(dirname \"$0\")/pid\"\ncat > /dev/null";
    let program = stand_in(&repo, body);
    let pid = Rc::new(RefCell::new(String::new()));
    let seen = Rc::clone(&pid);
    let action = move || {
        // answers once the program runs
        *seen.borrow_mut() = fs::read_to_string(&pipe)?;
        Err(io::Error::from_raw_os_error(EIO))
    };
    let (result, reads) = at_readlink("ln", 2, action, || {
        repo.archive_with("w00", true, &repo.archives(), Some(&program))
    });
    let expected = refused(
        "unreadable",
        "ln cannot be read (Input/output error)",
        NO_READ,
    );
    assert_eq!((result, reads), (Err(expected), 2));
    assert!(gone(&pid.borrow()));
    assert_eq!(names(&repo.adir()), Vec::<String>::new());
}

/// The first `zstd` outside the repository, or the one that the caller names.
#[test]
fn zstd_is_looked_up_outside_the_repository() {
    use crate::forge::MapEnviron;
    use std::os::unix::fs::PermissionsExt;

    let repo = Repo::new("ra-zstd-search");
    let tool = |name: &str| {
        let path = repo.base.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    };
    let own = tool("repo/bin/zstd");
    let outside = tool("outside/bin/zstd");
    fs::create_dir(repo.base.join("links")).unwrap();
    symlink(&own, repo.base.join("links/zstd")).unwrap();
    let found = |folders: &[PathBuf], named: Option<&OsStr>| {
        let environ = MapEnviron(vec![(
            "PATH".into(),
            std::env::join_paths(folders).unwrap(),
        )]);
        let options = ApplyOptions {
            archive_root: &repo.archives(),
            now: NOW,
            apply: false,
            zstd: named,
        };
        repo.with_context(|context| {
            let forge = Forge {
                environ: &environ,
                ..context.forge
            };
            super::super::program(&ReportContext { forge, ..*context }, &repo.root(), &options)
        })
    };
    let entries = [
        repo.root().join("bin"),
        repo.base.join("links"),
        "bin".into(),
        "".into(),
    ];
    let rest = outside.parent().unwrap().to_owned();
    for entry in entries {
        let both = [entry.clone(), rest.clone()];
        assert_eq!(found(&both, None).unwrap(), outside, "{entry:?}");
        let error = found(&[entry], None).unwrap_err();
        let missing =
            matches!(&error, Failure::Report(ReportError::Refused(e)) if e.code == "zstd_missing");
        assert!(missing, "{error:?}");
    }
    let named = Some(own.as_os_str());
    assert_eq!(found(&[rest], named).unwrap(), own);
}
