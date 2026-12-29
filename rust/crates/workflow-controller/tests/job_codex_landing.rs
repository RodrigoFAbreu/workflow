//! A Ctrl-C at each point where the landing of a job and its recovery look for one: what is on disk
//! then is enough to end the job, and a branch that moved is always told.

mod scratch_repo;

use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use scratch_repo::{git, Folder};
use workflow_controller::codex_worker_landing::Outcome;
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::codex_worker_tree::{prepare, Options};
use workflow_controller::job::{
    apply_landing, end_group, land, land_and_record, persist, read_job_record,
    reconcile_codex_worker, reconciled_details, JobError, JobProcesses, Processes, Site,
    STATUS_FAILED, STATUS_FINISHED,
};
use workflow_controller::value::Value;
use workflow_controller::worker::OwnedProcess;
use workflow_core::clock::FixedClock;
use workflow_core::pyfmt::conv::PyInt;
use workflow_platform::process::Interrupts;

const JOB: &str = "job1";

fn text(value: &str) -> Value {
    Value::Str(value.to_owned())
}

fn table(items: Vec<(&str, Value)>) -> Value {
    Value::Dict(items.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn field<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    let next = |value: &'a Value, key: &&str| value.get(key).unwrap_or(&Value::None);
    keys.iter().fold(value, next)
}

fn clock() -> FixedClock {
    FixedClock::from_stamp("2026-01-02T03:04:05Z").unwrap()
}

/// A job whose worker has ended with one commit in its clone.
struct Scene {
    _folder: Folder,
    root: PathBuf,
    runtime: PathBuf,
    clone: PathBuf,
    base: String,
    tip: String,
}

impl Scene {
    fn new(is_implementer: bool) -> Self {
        let folder = Folder::new();
        let (root, runtime) = (folder.path().join("managed"), folder.path().join("rt"));
        folder.write("managed/src.txt", "one\n");
        folder.write("managed/.gitignore", "out/\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        let layout = WorkerLayout::new(&runtime, JOB);
        let options = Options::default();
        let made = prepare(&root, &layout, &base, &options, &Interrupts::never()).unwrap();
        fs::write(made.path.join("work.txt"), "work\n").unwrap();
        git(&made.path, &["add", "work.txt"]);
        git(&made.path, &["commit", "-q", "-m", "work"]);
        let tip = git(&made.path, &["rev-parse", "HEAD"]);
        let mut record = table(vec![
            ("job_id", text(JOB)),
            ("status", text("COMPLETED")),
            ("work_item_id", text("item-1")),
            (
                "codex_worker",
                table(vec![
                    ("implementer", Value::Bool(is_implementer)),
                    ("clone", made.to_value()),
                ]),
            ),
        ]);
        let details = table(vec![]);
        persist(&runtime, JOB, &mut record, "completed", &details, &clock()).unwrap();
        Scene {
            _folder: folder,
            root,
            runtime,
            clone: made.path,
            base,
            tip,
        }
    }

    fn record(&self) -> Value {
        read_job_record(&self.runtime.join("jobs/job1.json")).unwrap()
    }

    fn head(&self) -> String {
        git(&self.root, &["rev-parse", "HEAD"])
    }

    fn with<T>(&self, interrupts: &Interrupts, call: impl FnOnce(&Site) -> T) -> T {
        call(&Site::new(&self.root, &self.runtime, &clock(), interrupts))
    }

    /// Brings the job on disk to its end, as `resume` does.
    fn reconcile(&self, interrupts: &Interrupts) -> Result<Value, JobError> {
        let processes = JobProcesses {
            scan: &|_| Ok((vec![], true)),
            guidance: &|_| Ok(String::new()),
            on: &Processes::system(),
        };
        self.with(interrupts, |site| {
            reconcile_codex_worker(site, self.record(), &processes, |mut record| {
                if let Value::Dict(items) = &mut record {
                    items.retain(|(key, _)| key != "status");
                    items.push(("status".to_owned(), text(STATUS_FINISHED)));
                }
                let details = reconciled_details(&record);
                let runtime = &self.runtime;
                persist(runtime, JOB, &mut record, "reconciled", &details, &clock())?;
                Ok(record)
            })
        })
    }

    /// The end of the job tells what happened to the branch, and nothing is lost.
    fn assert_ended(&self, record: &Value, point: u32) {
        let landing = |key| field(record, &["codex_worker", "landing", key]);
        let refs = git(&self.root, &["for-each-ref", "--format=%(refname)"]);
        assert_eq!(refs, "refs/heads/trunk", "{point}");
        assert_eq!(git(&self.root, &["status", "--porcelain"]), "", "{point}");
        if self.head() == self.tip {
            assert_eq!(
                field(record, &["status"]),
                &text(STATUS_FINISHED),
                "{point}"
            );
            assert_eq!(landing("outcome"), &text("landed"), "{point}");
            assert!(!self.clone.exists(), "{point}");
        } else {
            assert_eq!(self.head(), self.base, "{point}");
            assert_eq!(field(record, &["status"]), &text(STATUS_FAILED), "{point}");
            assert_eq!(landing("outcome"), &text("refused"), "{point}");
            assert!(self.clone.exists(), "{point}");
        }
    }
}

/// Runs `attempt` with a Ctrl-C at its first check, at its second one and so on, until it no longer
/// meets one. Gives how many it met.
fn at_each_check(mut attempt: impl FnMut(u32, &Interrupts) -> bool) -> u32 {
    let mut point = 1;
    while attempt(point, &Interrupts::at_checks(&[point])) {
        point += 1;
        assert!(point < 200, "the checks do not end");
    }
    point - 1
}

#[test]
fn a_ctrl_c_in_a_landing_is_recovered() {
    let mut written = Vec::new();
    let met = at_each_check(|point, interrupts| {
        let scene = Scene::new(true);
        let mut record = scene.record();
        let ended = scene.with(interrupts, |site| land_and_record(site, &mut record, false));
        let is_met = matches!(ended, Err(JobError::Interrupted));
        assert!(is_met || matches!(ended, Ok(true)), "{point}: {ended:?}");
        let on_disk = scene.record();
        assert_eq!(field(&on_disk, &["status"]), &text("COMPLETED"), "{point}");
        let outcome = field(&on_disk, &["codex_worker", "landing", "outcome"]).clone();
        // The branch never moves unannounced.
        assert!(
            outcome != Value::None || scene.head() == scene.base,
            "{point}"
        );
        written.push(outcome);
        let done = scene.reconcile(&Interrupts::never()).unwrap();
        assert_eq!(done, scene.record());
        scene.assert_ended(&done, point);
        is_met
    });
    assert!(met > 10, "{met}");
    written.dedup();
    assert_eq!(written, [Value::None, text("started"), text("landed")]);
}

#[test]
fn a_ctrl_c_in_a_recovery_is_recovered() {
    for has_landed in [true, false] {
        let met = at_each_check(|point, interrupts| {
            let scene = Scene::new(true);
            let mut record = scene.record();
            if has_landed {
                // Everything but the write of how it ended.
                let landing =
                    scene.with(&Interrupts::never(), |site| land(site, &mut record, false));
                assert_eq!(landing.unwrap().outcome, Outcome::Landed);
            }
            let before = scene.record();
            let ended = scene.reconcile(interrupts);
            let is_met = matches!(ended, Err(JobError::Interrupted));
            if is_met {
                assert_eq!(scene.record(), before, "{point}");
                scene.reconcile(&Interrupts::never()).unwrap();
            }
            assert_eq!(scene.head() == scene.tip, has_landed);
            scene.assert_ended(&scene.record(), point);
            is_met
        });
        assert!(met > 2, "{met}");
    }
}

#[test]
fn a_ctrl_c_ends_the_wait_for_processes() {
    let scans = Cell::new(0);
    // No process has the number, so nobody gets the signal, and the scan goes on to give it.
    let left = OwnedProcess {
        pid: PyInt::from_i64(4_194_400),
        start_ticks: Value::int(1),
        source: text("tag"),
        cmdline: text(""),
    };
    let processes = JobProcesses {
        scan: &|_| {
            scans.set(scans.get() + 1);
            Ok((vec![left.clone()], true))
        },
        guidance: &|_| Ok(String::new()),
        on: &Processes::system(),
    };
    let record = table(vec![("job_id", text(JOB)), ("codex_worker", table(vec![]))]);
    let (clock, interrupts) = (clock(), Interrupts::at_checks(&[3]));
    let site = Site::new(
        Path::new("/managed"),
        Path::new("/runtime"),
        &clock,
        &interrupts,
    );
    let ended = end_group(&record, &processes, &site);
    assert!(matches!(ended, Err(JobError::Interrupted)), "{ended:?}");
    assert_eq!(scans.get(), 3);
}

/// A failure of Git that a Ctrl-C caused is not a ref that could not be deleted.
#[test]
fn a_ctrl_c_is_not_a_ref_that_was_left() {
    let scene = Scene::new(false);
    let mut record = scene.record();
    let never = Interrupts::never();
    scene
        .with(&never, |site| land(site, &mut record, false))
        .unwrap();
    let met = at_each_check(|_, interrupts| {
        let mut record = scene.record();
        match scene.with(interrupts, |site| apply_landing(site, &mut record)) {
            Err(JobError::Interrupted) => {
                let landing = field(&record, &["codex_worker", "landing", "outcome"]);
                assert_eq!(landing, &text("started"));
                true
            }
            done => {
                assert!(!done.unwrap().is_refused);
                let left = field(&record, &["codex_worker", "landing", "ref_left"]);
                assert_eq!(left, &Value::Bool(false));
                false
            }
        }
    });
    assert!(met > 2, "{met}");
}

/// Runs a line of the shell in the clone.
fn shell(clone: &Path, line: &str) {
    let done = Command::new("sh")
        .args(["-ec", line])
        .current_dir(clone)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status();
    assert!(done.unwrap().success(), "{line}");
}

const COMMIT: &str = "git -c user.name=t -c user.email=t@invalid commit -q -m more";

/// The clone stays when it holds something that neither the commits nor a status show.
#[test]
fn a_clone_with_something_that_does_not_show_is_kept() {
    let watch = |flag: &str| format!("git update-index {flag} src.txt; echo two > src.txt");
    let kept = [
        (watch("--assume-unchanged"), "unwatched"),
        (watch("--skip-worktree"), "unwatched"),
        (
            format!("echo notes/ >> .gitignore; git add .gitignore; {COMMIT}; mkdir notes; echo n > notes/a"),
            "ignored",
        ),
        ("mkdir notes; echo '*' > notes/.gitignore; echo n > notes/a".to_owned(), "ignored"),
    ];
    for (line, key) in kept {
        let scene = Scene::new(true);
        shell(&scene.clone, &line);
        let mut record = scene.record();
        let goes_on = scene.with(&Interrupts::never(), |site| {
            land_and_record(site, &mut record, false)
        });
        assert!(goes_on.unwrap(), "{line}");
        let landing = |key| field(&record, &["codex_worker", "landing", key]);
        assert_eq!(landing("outcome"), &text("landed"), "{line}");
        assert_eq!(landing("clone_kept"), &Value::Bool(true), "{line}");
        let left = landing("tree_left");
        assert_eq!(field(left, &["reason"]), &text("unseen_work"), "{line}");
        assert_ne!(
            field(left, &[key]),
            &Value::Int("0".to_owned()),
            "{line}: {left:?}"
        );
        assert!(scene.clone.join("src.txt").exists(), "{line}");
    }
}

/// What the rules of the base ignore, and what a tool marked as its own, keeps no clone.
#[test]
fn a_clone_with_the_files_of_a_build_is_removed() {
    let tag = "Signature: 8a477f597d28d172789f06886806bc55";
    let removed = [
        "mkdir -p out/deep; echo o > out/deep/a".to_owned(),
        format!("mkdir -p .cache/v; echo '*' > .cache/.gitignore; echo '{tag}' > .cache/CACHEDIR.TAG; echo c > .cache/v/a"),
        "mkdir -p env/lib; echo '*' > env/.gitignore; echo home > env/pyvenv.cfg; echo e > env/lib/a".to_owned(),
        format!("echo '# a remark' >> .gitignore; git add .gitignore; {COMMIT}; mkdir out; echo o > out/a"),
    ];
    for line in removed {
        let scene = Scene::new(true);
        shell(&scene.clone, &line);
        let mut record = scene.record();
        let goes_on = scene.with(&Interrupts::never(), |site| {
            land_and_record(site, &mut record, false)
        });
        assert!(goes_on.unwrap(), "{line}");
        let left = field(&record, &["codex_worker", "landing", "tree_left"]);
        assert_eq!(left, &Value::None, "{line}");
        let named = field(&record, &["codex_worker", "landing", "tool_folders"]);
        let tool = [".cache", "env"]
            .into_iter()
            .find(|name| line.contains(*name));
        let wanted = tool.map_or(Value::None, |name| Value::List(vec![text(name)]));
        assert_eq!(named, &wanted, "{line}");
        assert!(!scene.clone.exists(), "{line}");
    }
}

/// The clone of a role that is not the checkpoint is removed when its commits have landed.
#[test]
fn the_clone_of_another_role_goes_after_the_landing() {
    let scene = Scene::new(false);
    shell(&scene.clone, "echo n > new.txt");
    let mut record = scene.record();
    let goes_on = scene.with(&Interrupts::never(), |site| {
        land_and_record(site, &mut record, false)
    });
    assert!(goes_on.unwrap());
    let landing = |key| field(&record, &["codex_worker", "landing", key]);
    assert_eq!(landing("outcome"), &text("landed"));
    assert_eq!(landing("clone_kept"), &Value::Bool(false));
    assert_eq!(landing("tree_left"), &Value::None);
    assert_eq!(scene.head(), scene.tip);
    assert!(!scene.clone.exists());
}

/// The clean-up after an interruption compares the clone with what landed.
#[test]
fn a_clone_that_is_not_what_landed_is_kept() {
    let kept = [
        ("git replace HEAD HEAD~1".to_owned(), "refs"),
        // It holds nothing else.
        ("git update-ref refs/remotes/origin/trunk HEAD".to_owned(), ""),
        ("git update-ref refs/keep/one $(git commit-tree -m x HEAD^{tree})".to_owned(), "refs"),
        (format!("git commit-tree -m x HEAD^{{tree}} > /dev/null; echo m > more.txt; git add more.txt; {COMMIT}"), "refs"),
        ("mkdir -p .git/info; echo notes/ >> .git/info/exclude; mkdir notes; echo n > notes/a".to_owned(), "ignored"),
        ("echo notes/ > .git/rules; git config core.excludesFile \"$PWD/.git/rules\"; mkdir notes; echo n > notes/a".to_owned(), "untracked"),
    ];
    for (line, key) in kept {
        let scene = Scene::new(true);
        let aside = scene.runtime.join("aside");
        let copy = |from: &Path, to: &Path| {
            let done = Command::new("cp").arg("-a").args([from, to]).status();
            assert!(done.unwrap().success());
        };
        copy(&scene.clone, &aside);
        let mut record = scene.record();
        let ended = scene.with(&Interrupts::never(), |site| {
            land_and_record(site, &mut record, false)
        });
        assert!(ended.unwrap() && !scene.clone.exists(), "{line}");
        copy(&aside, &scene.clone);
        shell(&scene.clone, &format!("export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@invalid GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@invalid; {line}"));
        let done = scene.reconcile(&Interrupts::never()).unwrap();
        let left = field(&done, &["codex_worker", "landing", "tree_left"]);
        if key.is_empty() {
            assert!(
                left == &Value::None && !scene.clone.exists(),
                "{line}: {left:?}"
            );
            continue;
        }
        // A rule of a file that the settings name hides nothing from the count.
        let reason = match key {
            "untracked" => "unfinished_work",
            _ => "unseen_work",
        };
        assert_eq!(field(left, &["reason"]), &text(reason), "{line}");
        let nothing = [Value::List(vec![]), Value::Int("0".to_owned())];
        assert!(!nothing.contains(field(left, &[key])), "{line}: {left:?}");
        assert!(scene.clone.exists(), "{line}");
    }
}

/// Git cannot delete a ref whose lock file is there.
#[test]
fn a_recovery_names_a_landing_ref_that_stays() {
    let scene = Scene::new(false);
    let mut record = scene.record();
    let never = Interrupts::never();
    let landed = scene.with(&never, |site| land(site, &mut record, false));
    landed.unwrap();
    let name = format!("refs/controller/landing/{JOB}");
    git(&scene.root, &["update-ref", &name, &scene.tip]);
    let lock = scene.root.join(format!(".git/{name}.lock"));
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    fs::write(lock, "").unwrap();
    let mut record = scene.record();
    let found = scene.with(&never, |site| apply_landing(site, &mut record));
    assert!(!found.unwrap().is_refused);
    let landing = |key| field(&record, &["codex_worker", "landing", key]);
    assert_eq!(landing("ref_left"), &Value::Bool(true));
    assert_eq!(landing("ref"), &text(&name));
    let message =
        format!("the landing ref could not be deleted; delete it with `git update-ref -d {name}`");
    assert_eq!(landing("message"), &text(&message));
}
