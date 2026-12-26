//! The clone of a Codex worker where the parity cases cannot reach: a Ctrl-C at each point, and a commit
//! as the worker's commands make it.

mod scratch_repo;

use std::cell::Cell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use scratch_repo::{git, Folder};
use workflow_controller::codex_worker_sandbox::{
    check_guard, command_environment, guard_digest_like, WorkerLayout,
};
use workflow_controller::codex_worker_tree::{
    prepare, prepare_with, scrubbed_runner, Cause, Options, Prepared, Result, Runners, TreeError,
    WORKER_AUTHOR_EMAIL, WORKER_AUTHOR_NAME,
};
use workflow_core::git::GitOutput;
use workflow_platform::process::Interrupts;

struct Scene {
    folder: Folder,
    root: PathBuf,
    base: String,
    layout: WorkerLayout,
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        let root = folder.path().join("managed");
        fs::create_dir(&root).unwrap();
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        folder.write("managed/src.txt", "one\n");
        git(&root, &["add", "src.txt"]);
        git(&root, &["commit", "-q", "-m", "init"]);
        folder.write("rt/worker/job1/keep", "");
        Scene {
            base: git(&root, &["rev-parse", "HEAD"]),
            layout: WorkerLayout::new(&folder.path().join("rt"), OsStr::new("job1")),
            folder,
            root,
        }
    }

    fn prepare(&self, interrupts: &Interrupts) -> Result<Prepared> {
        let options = Options {
            read_only: true,
            ..Options::default()
        };
        prepare(&self.root, &self.layout, &self.base, &options, interrupts)
    }

    /// No clone is there, and the other files of the job are.
    fn assert_no_clone(&self) {
        let base = self.folder.path().join("rt/worker/job1");
        let names = fs::read_dir(base).unwrap();
        let names: Vec<OsString> = names.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(names, ["keep"]);
    }
}

/// A Ctrl-C ends the preparation at each point where it is looked for, and leaves nothing of the clone.
#[test]
fn a_ctrl_c_leaves_no_part_of_a_clone() {
    let scene = Scene::new();
    let mut points = 0;
    loop {
        let ended = scene.prepare(&Interrupts::at_checks(&[points + 1]));
        if ended.is_ok() {
            break;
        }
        assert!(matches!(ended, Err(TreeError::Interrupted)), "{ended:?}");
        scene.assert_no_clone();
        points += 1;
    }
    // Before each of the 7 reads of the managed repository and of the 8 commands of the clone, before
    // the clone as a whole and before its digest.
    assert_eq!(points, 17);
    assert_eq!(git(&scene.root, &["status", "--porcelain"]), "");
}

/// A Ctrl-C reaches Git too: when a command fails and one is pending, the Ctrl-C is the reason.
#[test]
fn a_ctrl_c_is_the_reason_when_git_fails_of_it() {
    let scene = Scene::new();
    let base = scene.layout.base();
    let managed = scrubbed_runner(&base);
    let own = scrubbed_runner(&base);
    let runs = Cell::new(0);
    let fails_second = |argv: &[OsString]| {
        runs.set(runs.get() + 1);
        if runs.get() < 2 {
            return own(argv);
        }
        Ok(GitOutput {
            status: -2,
            stdout: Vec::new(),
            stderr: Vec::new(),
        })
    };
    let runners = Runners {
        managed: &managed,
        clone: &fails_second,
    };
    let options = Options::default();
    let run = |interrupts: &Interrupts| {
        runs.set(0);
        let (root, layout, base) = (&scene.root, &scene.layout, &scene.base);
        let ended = prepare_with(root, layout, base, &options, &runners, interrupts);
        assert_eq!(runs.get(), 2);
        scene.assert_no_clone();
        ended
    };
    match run(&Interrupts::never()) {
        Err(TreeError::Refused(error)) => {
            assert_eq!(error.cause, Cause::CloneFailed);
            assert!(error.message.contains("git remote remove"), "{error:?}");
        }
        other => panic!("no refusal: {other:?}"),
    }
    // The 5 reads, the clone as a whole, its command, the next one, and after that one failed.
    let ended = run(&Interrupts::at_checks(&[9]));
    assert!(matches!(ended, Err(TreeError::Interrupted)), "{ended:?}");
}

/// The commands of a worker have no name of their own: the clone gives it, and a commit passes the guard.
#[test]
fn a_commit_with_the_environment_of_the_worker_has_its_author() {
    let scene = Scene::new();
    let prepared = scene.prepare(&Interrupts::never()).unwrap();
    fs::create_dir_all(scene.layout.home()).unwrap();
    fs::write(prepared.path.join("new.txt"), "two\n").unwrap();
    for args in [&["add", "new.txt"][..], &["commit", "-q", "-m", "work"]] {
        let done = Command::new("git")
            .arg("-C")
            .arg(&prepared.path)
            .args(args)
            .env_clear()
            .envs(command_environment(&scene.layout))
            .output()
            .unwrap();
        assert!(done.status.success(), "{done:?}");
    }
    let names = git(
        &prepared.path,
        &["log", "-1", "--format=%an <%ae>|%cn <%ce>"],
    );
    let worker = format!("{WORKER_AUTHOR_NAME} <{WORKER_AUTHOR_EMAIL}>");
    assert_eq!(names, format!("{worker}|{worker}"));
    let now = guard_digest_like(&prepared.path, &prepared.guard).unwrap();
    check_guard(&prepared.guard, &now).unwrap();
}
