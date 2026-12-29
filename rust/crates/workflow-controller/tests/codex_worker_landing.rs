//! The landing of a Codex worker's commits where the parity cases cannot reach: a Ctrl-C at each point,
//! and a clone whose commit graph lies.

mod scratch_repo;

use std::cell::{Cell, RefCell};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use scratch_repo::{git, Folder};
use workflow_controller::codex_worker_landing::{
    land_with, recover, recover_with, runner, unfinished_work, unfinished_work_with, Cause,
    Landing, Outcome, Recovery, Request,
};
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::codex_worker_tree::{managed_hooks, prepare, Options, Prepared};
use workflow_controller::gitrepo::Runner;
use workflow_controller::review::ReviewError;
use workflow_controller::value::Value;
use workflow_core::git::GitOutput;
use workflow_core::sys_access::interrupt_flag;
use workflow_platform::process::Interrupts;

const LANDING_REF: &str = "refs/controller/landing/job1";

struct Scene {
    _folder: Folder,
    root: PathBuf,
    runtime: PathBuf,
    prepared: Prepared,
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        let (root, runtime) = (folder.path().join("managed"), folder.path().join("rt"));
        folder.write("managed/src.txt", "one\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        git(&root, &["add", "src.txt"]);
        git(&root, &["commit", "-q", "-m", "init"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        let layout = WorkerLayout::new(&runtime, OsStr::new("job1"));
        let options = Options::default();
        let prepared = prepare(&root, &layout, &base, &options, &Interrupts::never()).unwrap();
        Scene {
            _folder: folder,
            root,
            runtime,
            prepared,
        }
    }

    /// Commits a file in the clone, and gives the commit.
    fn commit(&self, name: &str) -> String {
        let clone = &self.prepared.path;
        fs::write(clone.join(name), "work\n").unwrap();
        git(clone, &["add", name]);
        git(clone, &["commit", "-q", "-m", "work"]);
        git(clone, &["rev-parse", "HEAD"])
    }

    /// Lands with `wrap` around each command, and tells the tips that were announced.
    fn land(
        &self,
        wrap: &dyn Fn(&Runner, &[OsString]) -> GitOutput,
        interrupts: &Interrupts,
    ) -> (Result<Landing, ReviewError>, Vec<String>) {
        let request = Request {
            managed_root: &self.root,
            prepared: &self.prepared,
            runtime_root: &self.runtime,
            job_id: "job1",
            worker_breach: false,
            surface: None,
        };
        let mut intents = Vec::new();
        let mut on_intent = |tip: &str| {
            intents.push(tip.to_owned());
            Ok(())
        };
        let runners = |ceiling: &Path, fetch: bool| -> Box<Runner<'_>> {
            let real = runner(ceiling, fetch);
            Box::new(move |argv| Ok(wrap(&*real, argv)))
        };
        let ended = land_with(&request, &mut on_intent, &runners, interrupts);
        (ended, intents)
    }

    fn refs(&self) -> String {
        git(&self.root, &["for-each-ref", "--format=%(refname)"])
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "HEAD"])
    }

    /// The record of a job that was announced this tip, or none.
    fn record(&self, tip: Option<&str>) -> Value {
        let text = |text: &str| Value::Str(text.to_owned());
        let table = |items: Vec<(&str, Value)>| {
            Value::Dict(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
        };
        let base = || text(&self.prepared.base);
        let clone = table(vec![
            ("path", text(self.prepared.path.to_str().unwrap())),
            ("branch", text("trunk")),
            ("base", base()),
        ]);
        let mut worker = vec![("clone", clone)];
        worker.extend(tip.map(|tip| {
            let block = vec![
                ("outcome", text("started")),
                ("base", base()),
                ("tip", text(tip)),
                ("branch", text("trunk")),
            ];
            ("landing", table(block))
        }));
        table(vec![
            ("job_id", text("job1")),
            ("codex_worker", table(worker)),
        ])
    }

    fn recover(&self, tip: Option<&str>) -> Recovery {
        recover(&self.root, &self.record(tip), &Interrupts::never()).unwrap()
    }
}

fn plain(real: &Runner, argv: &[OsString]) -> GitOutput {
    real(argv).unwrap()
}

fn has(argv: &[OsString], word: &str) -> bool {
    argv.iter().any(|arg| arg == word)
}

/// What Git gives when a Ctrl-C reaches it.
fn killed() -> GitOutput {
    GitOutput {
        status: -2,
        stdout: Vec::new(),
        stderr: Vec::new(),
    }
}

/// A Ctrl-C ends the landing at each point where it is looked for: nothing moved, no ref stays, and the
/// recovery says so. The merge and what follows is not one of the points.
#[test]
fn a_ctrl_c_before_the_merge_leaves_the_managed_repository_alone() {
    let scene = Scene::new();
    let tip = scene.commit("work.txt");
    let mut announced = 0;
    let mut points = 0;
    loop {
        let commands = RefCell::new(Vec::new());
        let seen = |real: &Runner, argv: &[OsString]| {
            commands.borrow_mut().push(argv.to_vec());
            real(argv).unwrap()
        };
        let (ended, intents) = scene.land(&seen, &Interrupts::at_checks(&[points + 1]));
        let commands = commands.take();
        if let Ok(landing) = ended {
            assert_eq!(landing.outcome, Outcome::Landed);
            break;
        }
        assert!(matches!(ended, Err(ReviewError::Interrupted)), "{ended:?}");
        assert!(!commands.iter().any(|argv| has(argv, "merge")));
        assert_eq!(scene.head(), scene.prepared.base);
        assert_eq!(scene.refs(), "refs/heads/trunk");
        assert_eq!(git(&scene.root, &["status", "--porcelain"]), "");
        let tip = (!intents.is_empty()).then_some(tip.as_str());
        let found = scene.recover(tip);
        assert_eq!(found.cause, Some(Cause::LandingInterrupted));
        assert!(!found.remove_tree);
        announced += u32::from(tip.is_some());
        points += 1;
    }
    // After the tip was announced: before the fetch, the read of its ref, the three reads of the range
    // and the merge.
    assert_eq!(announced, 6);
    assert!(points > announced);
    assert_eq!(scene.head(), tip);
}

/// A Ctrl-C while the merge runs: when Git succeeds, the landing says what is true; when Git fails of it,
/// the recovery decides, whether or not the branch moved.
#[test]
fn a_ctrl_c_during_the_merge_never_hides_a_move() {
    // Each check passes until the merge has run, then one is pending.
    let run = |scene: &Scene, moves: bool, reports: bool| {
        let interrupts = pending_after_merge(scene);
        let wrap = |real: &Runner, argv: &[OsString]| {
            if !has(argv, "merge") {
                return real(argv).unwrap();
            }
            let done = if moves { real(argv).unwrap() } else { killed() };
            if reports {
                done
            } else {
                killed()
            }
        };
        scene.land(&wrap, &interrupts).0
    };
    let scene = Scene::new();
    let tip = scene.commit("work.txt");
    let landing = run(&scene, true, true).unwrap();
    assert_eq!((landing.outcome, landing.moved), (Outcome::Landed, true));
    assert_eq!(landing.commits, [tip]);
    assert_eq!(scene.refs(), "refs/heads/trunk");

    for moves in [true, false] {
        let scene = Scene::new();
        let tip = scene.commit("work.txt");
        let ended = run(&scene, moves, false);
        assert!(matches!(ended, Err(ReviewError::Interrupted)), "{ended:?}");
        assert_eq!(scene.refs(), "refs/heads/trunk");
        assert_eq!(scene.head() == tip, moves);
        let found = scene.recover(Some(&tip));
        let cause = (!moves).then_some(Cause::LandingInterrupted);
        assert_eq!((found.cause, found.remove_tree), (cause, moves));
    }
}

/// A Ctrl-C that comes when the last look at the merge is over is still pending when the ref is deleted.
/// Only this test's thread has the name that makes a thread look at the flag.
#[test]
fn a_pending_ctrl_c_does_not_leave_the_ref() {
    let look = || {
        let scene = Scene::new();
        scene.commit("work.txt");
        let is_merged = Cell::new(false);
        let wrap = |real: &Runner, argv: &[OsString]| {
            let done = real(argv).unwrap();
            is_merged.set(is_merged.get() || has(argv, "merge"));
            if is_merged.get() && has(argv, "ls-files") {
                interrupt_flag().store(true, Ordering::SeqCst);
            }
            done
        };
        let (ended, _) = scene.land(&wrap, &Interrupts::never());
        let was_pending = interrupt_flag().swap(false, Ordering::SeqCst);
        assert!(was_pending, "it stays pending");
        let landing = ended.unwrap();
        assert_eq!((landing.outcome, landing.left_ref), (Outcome::Landed, None));
        assert_eq!(scene.refs(), "refs/heads/trunk");
    };
    let thread = std::thread::Builder::new().name("main".to_owned());
    thread.spawn(look).unwrap().join().unwrap();
}

/// A Ctrl-C while the ref is deleted after the merge: the recovery deletes it, not the landing.
#[test]
fn a_ctrl_c_during_the_deletion_of_the_ref_is_no_ref_that_was_left() {
    let scene = Scene::new();
    let tip = scene.commit("work.txt");
    let fails = |real: &Runner, argv: &[OsString]| {
        if has(argv, "update-ref") {
            return killed();
        }
        real(argv).unwrap()
    };
    for point in 1.. {
        let (ended, _) = scene.land(&fails, &Interrupts::at_checks(&[point]));
        assert!(matches!(ended, Err(ReviewError::Interrupted)), "{ended:?}");
        if scene.head() == tip {
            break;
        }
    }
    let found = scene.recover(Some(&tip));
    assert!(found.delete_ref && found.cause.is_none(), "{found:?}");
}

/// The first check after the merge finds a Ctrl-C.
fn pending_after_merge(scene: &Scene) -> Interrupts {
    for point in 1.. {
        let merged = Cell::new(false);
        let fails = |real: &Runner, argv: &[OsString]| {
            if has(argv, "merge") {
                merged.set(true);
                return killed();
            }
            real(argv).unwrap()
        };
        let (ended, _) = scene.land(&fails, &Interrupts::at_checks(&[point]));
        assert!(matches!(ended, Err(ReviewError::Interrupted)), "{ended:?}");
        if merged.get() {
            return Interrupts::at_checks(&[point]);
        }
    }
    unreachable!()
}

/// The recovery and the look for unfinished work write nothing, so a Ctrl-C ends them at any step.
#[test]
fn a_ctrl_c_ends_the_reads_after_an_interruption() {
    let scene = Scene::new();
    let tip = scene.commit("work.txt");
    let clone = scene.prepared.path.to_str().unwrap();
    git(&scene.root, &["fetch", "-q", clone, "trunk"]);
    git(&scene.root, &["merge", "-q", "--ff-only", &tip]);
    let record = scene.record(Some(&tip));
    let mut points = 0;
    while recover(&scene.root, &record, &Interrupts::at_checks(&[points + 1])).is_err() {
        points += 1;
    }
    assert!(points >= 2, "{points}");
    let fails = |_: &Path, _: bool| -> Box<Runner<'_>> { Box::new(|_| Ok(killed())) };
    let interrupts = Interrupts::at_checks(&[2]);
    recover_with(&scene.root, &record, &fails, &interrupts).unwrap_err();

    let clone = &scene.prepared.path;
    let look = |interrupts: &Interrupts| unfinished_work(clone, &scene.runtime, "job1", interrupts);
    let mut points = 0;
    while look(&Interrupts::at_checks(&[points + 1])).is_err() {
        points += 1;
    }
    assert_eq!(points, 2);
    let interrupts = Interrupts::at_checks(&[2]);
    unfinished_work_with(clone, &scene.runtime, "job1", &fails, &interrupts).unwrap_err();
}

/// The number of a table of contents or a list of a commit graph.
fn number(data: &[u8]) -> usize {
    data.iter()
        .fold(0, |sum, byte| sum << 8 | usize::from(*byte))
}

/// Writes a commit graph that gives a merge only its first parent.
fn hide_second_parent(clone: &Path, merge: &str) {
    git(clone, &["commit-graph", "write", "--reachable"]);
    let path = clone.join(".git/objects/info/commit-graph");
    let mut data = fs::read(&path).unwrap();
    let chunk = |name: &[u8]| {
        let mut entries = data[8..].chunks(12).take(usize::from(data[6]));
        let entry = entries.find(|entry| entry.starts_with(name)).unwrap();
        number(&entry[4..])
    };
    let (fanout, ids, commits) = (chunk(b"OIDF"), chunk(b"OIDL"), chunk(b"CDAT"));
    let count = number(&data[fanout + 1020..fanout + 1024]);
    let id = |index: usize| {
        let start = ids + index * 20;
        let bytes = data[start..start + 20].iter();
        bytes.map(|byte| format!("{byte:02x}")).collect::<String>()
    };
    let index = (0..count).find(|index| id(*index) == merge).unwrap();
    let parent = commits + index * 36 + 24;
    data[parent..parent + 4].copy_from_slice(&0x7000_0000_u32.to_be_bytes());
    fs::remove_file(&path).unwrap();
    fs::write(&path, data).unwrap();
}

#[test]
fn a_forged_commit_graph_does_not_hide_a_merge() {
    let scene = Scene::new();
    let clone = &scene.prepared.path;
    git(clone, &["checkout", "-q", "-b", "side"]);
    scene.commit("side.txt");
    git(clone, &["checkout", "-q", "trunk"]);
    scene.commit("main.txt");
    git(clone, &["merge", "-q", "--no-ff", "-m", "merge", "side"]);
    git(clone, &["branch", "-q", "-D", "side"]);
    let merge = git(clone, &["rev-parse", "HEAD"]);
    // Git can read the commit that it is asked for past the graph, so the merge is not the last one.
    scene.commit("top.txt");
    hide_second_parent(clone, &merge);
    let shown = git(clone, &["rev-list", "--parents", "trunk"]);
    let line = shown.lines().find(|line| line.starts_with(&merge)).unwrap();
    assert_eq!(line.split(' ').count(), 2, "the graph must lie");

    let (landing, intents) = scene.land(&plain, &Interrupts::never());
    let landing = landing.unwrap();
    assert_eq!(landing.outcome, Outcome::Refused(Cause::MergeCommit));
    assert!(intents.is_empty());
    assert_eq!(scene.head(), scene.prepared.base);
    assert!(!scene.refs().contains(LANDING_REF));
}

/// The ref stays when Git cannot delete it. The block says so, and how to delete it, beside the words that
/// it has anyway.
#[test]
fn a_landing_ref_that_stays_is_named_with_the_command_that_deletes_it() {
    let left = format!(
        "the landing ref could not be deleted; delete it with `git update-ref -d {LANDING_REF}`"
    );
    for merges in [true, false] {
        let scene = Scene::new();
        scene.commit("work.txt");
        let fails = |argv: &[OsString]| has(argv, "update-ref") || (!merges && has(argv, "merge"));
        let wrap = |real: &Runner, argv: &[OsString]| match fails(argv) {
            true => GitOutput::failed(1, b"denied"),
            false => plain(real, argv),
        };
        let landing = scene.land(&wrap, &Interrupts::never()).0.unwrap();
        assert_eq!(landing.moved, merges);
        assert_eq!(landing.left_ref.as_deref(), Some(LANDING_REF));
        if merges {
            assert_eq!(landing.message, left);
        } else {
            assert!(
                landing.message.starts_with("the merge "),
                "{}",
                landing.message
            );
            assert!(landing.message.ends_with(&format!("; {left}")));
        }
        assert!(scene.refs().contains(LANDING_REF));
    }
}

/// The name of a hook can hold what ends a line elsewhere.
#[test]
fn a_hook_whose_name_holds_a_line_separator_is_one_hook() {
    let runner = |_: &[OsString]| Ok(GitOutput::ok(b"hook.a\x0cb.event post-merge\n"));
    let hooks = managed_hooks(Path::new("/none"), Some(&runner)).unwrap();
    assert_eq!(hooks, ["hook.a\x0cb.event post-merge"]);
}

/// A branch whose commit is lost is there, but it cannot be read.
#[test]
fn a_branch_without_its_commit_is_not_called_missing() {
    let scene = Scene::new();
    let base = &scene.prepared.base;
    let object = format!(".git/objects/{}/{}", &base[..2], &base[2..]);
    fs::remove_file(scene.root.join(object)).unwrap();
    let recovery = scene.recover(None);
    assert_eq!(recovery.cause, Some(Cause::LandingUnreadable));
    let expected = format!("the commit {base} of the branch trunk cannot be read");
    assert!(recovery.message.contains(&expected), "{}", recovery.message);

    let scene = Scene::new();
    git(&scene.root, &["update-ref", "-d", "refs/heads/trunk"]);
    let message = scene.recover(None).message;
    assert!(
        message.ends_with("the branch trunk cannot be read"),
        "{message}"
    );
    assert!(!message.contains("the commit"), "{message}");
}
