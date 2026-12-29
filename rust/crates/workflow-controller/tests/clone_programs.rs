//! A look at a clone starts no program that its settings name, or those of a repository in it.
//!
//! Each clone here names a program that would write a file in the folder of the test.

mod program;
mod scratch_repo;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use program::write_program;
use scratch_repo::{git, Folder};
use workflow_controller::codex_carry::{
    carry_in, check_out, compute, recover, start_block, CarrySet, CarryStop,
};
use workflow_controller::codex_review_role::{after_check, InputManifest};
use workflow_controller::codex_worker_landing::{
    land, runner, unfinished_work, unseen_work_with, Cause, Outcome, Request,
};
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::codex_worker_tree::{prepare, scrubbed_runner, Options, Prepared};
use workflow_controller::gitrepo::{run_in_clone, status_counts};
use workflow_controller::value::Value;
use workflow_platform::process::Interrupts;

/// One setting of a repository: its name, the lines of the shell that make it, where `$P` is the program,
/// and a command that would start the program.
struct Setting {
    name: &'static str,
    lines: String,
    starts: &'static str,
}

/// A change of a tracked file that keeps its size, so that Git has to read it.
const EDIT: &str = "touch -d 2001-01-01 src.txt; printf 'eno\\n' > src.txt; ";

fn settings() -> Vec<Setting> {
    let of = |name, lines: String, starts| Setting {
        name,
        lines,
        starts,
    };
    // The name of the filter as `printf` takes it, in the attributes and in the settings.
    let filter = |title, attribute: &str, name: &str, kind: &str, starts| {
        let lines = format!(
            "printf '* filter={attribute}\\n' > .git/info/attributes; \
             printf '[filter \"{name}\"]\\n {kind} = %s\\n' \"$P\" >> .git/config; "
        );
        of(title, lines, starts)
    };
    let status = "git status";
    let checkout = "git checkout -- src.txt";
    let missing = "git config core.repositoryFormatVersion 1; git config extensions.partialClone o; \
                   git config remote.o.promisor true; git config remote.o.url \"$PWD\"; \
                   git config remote.o.uploadpack \"$P\"; \
                   for pack in .git/objects/pack/*.pack; do test -e $pack || continue; \
                   mv $pack .git/pack; git unpack-objects -q < .git/pack; done; \
                   t=$(git rev-parse HEAD^{tree}); rm -f .git/objects/$(echo $t | cut -c1-2)/$(echo $t | cut -c3-); ";
    vec![
        filter("clean", "plant", "plant", "clean", status),
        filter("smudge", "plant", "plant", "smudge", checkout),
        filter("process", "plant", "plant", "process", status),
        filter("a name with =", "a=b", "a=b", "clean", status),
        filter("a name not UTF-8", "n\\377", "n\\377", "clean", status),
        filter("an empty name", "", "", "clean", status),
        filter("a name with a dot", "x.y", "x.y", "clean", status),
        of(
            "include",
            "printf '* filter=plant\\n' > .git/info/attributes; \
             printf '[filter \"plant\"]\\n clean = %s\\n' \"$P\" > .git/more; \
             git config include.path more; "
                .to_owned(),
            status,
        ),
        of("fsmonitor", "git config core.fsmonitor \"$P\"; ".to_owned(), status),
        of(
            "hooks",
            "mkdir -p .git/hooks; cp \"$P\" .git/hooks/post-index-change; \
             git config --unset-all core.hooksPath || true; "
                .to_owned(),
            "git read-tree HEAD",
        ),
        of(
            "core.hooksPath",
            "own=$(dirname \"$P\")/own; mkdir \"$own\"; cp \"$P\" \"$own/post-index-change\"; git config core.hooksPath \"$own\"; "
                .to_owned(),
            "git read-tree HEAD",
        ),
        of(
            "a hook of the settings",
            "git config hook.own.command \"$P\"; git config hook.own.event post-index-change; ".to_owned(),
            "git read-tree HEAD",
        ),
        of(
            "textconv",
            "printf '* diff=plant\\n' > .git/info/attributes; git config diff.plant.textconv \"$P\"; ".to_owned(),
            "git diff",
        ),
        of("external diff", "git config diff.external \"$P\"; ".to_owned(), "git diff"),
        of("a remote for missing objects", missing.to_owned(), "git ls-tree HEAD"),
        of(
            "ssh for missing objects",
            format!("{missing}git config remote.o.url ssh://host/x; git config core.sshCommand \"$P\"; "),
            "git ls-tree HEAD",
        ),
    ]
}

/// Whether this Git has hooks in its settings.
fn has_hooks_in_settings() -> bool {
    let version = git(Path::new("/"), &["--version"]);
    let numbers = version.trim_start_matches("git version ").split('.');
    let numbers: Vec<u32> = numbers.map_while(|number| number.parse().ok()).collect();
    numbers.as_slice() >= [2, 54].as_slice()
}

struct Scene {
    folder: Folder,
    root: PathBuf,
    runtime: PathBuf,
    prepared: Prepared,
}

impl Scene {
    fn new() -> Self {
        let folder = Folder::new();
        let (root, runtime) = (folder.path().join("managed"), folder.path().join("rt"));
        folder.write("managed/src.txt", "one\n");
        folder.write("managed/.gitignore", "build/\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "-m", "init"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        let layout = WorkerLayout::new(&runtime, OsStr::new("job1"));
        let options = Options::default();
        let prepared = prepare(&root, &layout, &base, &options, &Interrupts::never()).unwrap();
        plant(&folder);
        Scene {
            folder,
            root,
            runtime,
            prepared,
        }
    }

    fn clone(&self) -> &Path {
        &self.prepared.path
    }

    fn shell(&self, lines: &str) {
        shell(&self.folder, self.clone(), lines);
    }

    /// Asserts that the program did not run, and that it would have.
    fn assert_quiet(&self, setting: &Setting, at: &Path) {
        let name = setting.name;
        assert!(!has_run(&self.folder), "{name}: the program ran");
        if name == "a hook of the settings" && !has_hooks_in_settings() {
            return;
        }
        shell(&self.folder, at, &format!("{} || true", setting.starts));
        assert!(has_run(&self.folder), "{name}: it names no program");
    }

    fn unfinished(&self) -> Option<Value> {
        let never = Interrupts::never();
        unfinished_work(self.clone(), &self.runtime, "job1", &never).unwrap()
    }

    fn unseen(&self) -> Option<Value> {
        let base = Value::Str(self.prepared.base.clone());
        let branch = Value::Str(self.prepared.branch.clone());
        let landing = Value::Dict(vec![("base".into(), base), ("branch".into(), branch)]);
        let never = Interrupts::never();
        let clone = self.clone();
        let found = unseen_work_with(clone, &self.runtime, "job1", &landing, &runner, &never);
        found.unwrap().0
    }

    fn after_check(&self) -> Vec<String> {
        let layout = WorkerLayout::new(&self.runtime, OsStr::new("job1"));
        let none = InputManifest::new();
        after_check(&self.prepared, &layout, &none, &Interrupts::never()).unwrap()
    }

    /// The names beside the clone.
    fn beside(&self) -> Vec<OsString> {
        let entries = fs::read_dir(self.clone().parent().unwrap()).unwrap();
        entries.map(|entry| entry.unwrap().file_name()).collect()
    }
}

fn plant(folder: &Folder) {
    let text = format!("#!/bin/sh\necho x >> '{}'\nexit 1\n", ran(folder).display());
    write_program(&folder.path().join("prog"), &text);
}

fn ran(folder: &Folder) -> PathBuf {
    folder.path().join("ran")
}

fn has_run(folder: &Folder) -> bool {
    ran(folder).exists()
}

fn shell(folder: &Folder, place: &Path, lines: &str) {
    let done = Command::new("sh")
        .args(["-ec", lines])
        .current_dir(place)
        .env("P", folder.path().join("prog"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    let problem = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{lines}: {problem}");
}

/// Makes the repository `sub` in `clone`, with `lines` in it and a changed file, and adds it to the index.
fn nest(folder: &Folder, clone: &Path, lines: &str) {
    let lines = format!(
        "git init -q sub; cd sub; printf 'one\\n' > src.txt; git add src.txt; \
         git -c user.name=t -c user.email=t@invalid commit -q -m sub; {lines}{EDIT}cd ..; \
         id=$(git -C sub -c core.fsmonitor=false rev-parse HEAD); \
         git update-index --add --cacheinfo 160000,$id,sub"
    );
    shell(folder, clone, &lines);
    let _ = fs::remove_file(ran(folder));
}

/// The same, with the Git directory of `sub` elsewhere.
const GITFILE: &str = "mv .git ../.git/moved; echo 'gitdir: ../.git/moved' > .git; ";

fn field<'a>(value: &'a Option<Value>, key: &str) -> &'a Value {
    let value = value.as_ref().expect("a clone with something in it");
    value.get(key).unwrap_or(&Value::None)
}

fn assert_nested(found: &Option<Value>, name: &str) {
    let Value::Str(reason) = field(found, "unreadable") else {
        panic!("{name}: {found:?}");
    };
    assert_eq!(reason, "the worktree holds a nested git entry (sub/.git)");
}

#[test]
fn a_look_at_what_is_left_starts_no_program() {
    let one = Value::Int("1".to_owned());
    for setting in settings() {
        let name = setting.name;
        let scene = Scene::new();
        scene.shell(&format!("{}{EDIT}", setting.lines));
        let _ = fs::remove_file(ran(&scene.folder));
        let found = scene.unfinished();
        scene.unseen();
        if name.ends_with("for missing objects") {
            assert_ne!(field(&found, "unreadable"), &Value::None, "{found:?}");
        } else {
            assert_eq!(field(&found, "tracked"), &one, "{name}: {found:?}");
        }
        assert_eq!(scene.beside(), ["tree"], "{name}");
        scene.assert_quiet(&setting, scene.clone());
    }
}

#[test]
fn a_clone_with_another_repository_in_it_cannot_be_told() {
    for setting in settings() {
        for gitfile in ["", GITFILE] {
            let scene = Scene::new();
            let lines = format!("{}{gitfile}", setting.lines);
            nest(&scene.folder, scene.clone(), &lines);
            assert_nested(&scene.unfinished(), setting.name);
            assert_nested(&scene.unseen(), setting.name);
            scene.assert_quiet(&setting, &scene.clone().join("sub"));
        }
    }
}

/// A repository that comes between the check and the command: the command starts no Git in it.
#[test]
fn a_status_starts_no_git_in_another_repository() {
    for setting in settings() {
        let scene = Scene::new();
        nest(&scene.folder, scene.clone(), &setting.lines);
        let real = scrubbed_runner(scene.clone().parent().unwrap());
        let in_clone = |argv: &[OsString]| run_in_clone(&real, argv);
        let counts = status_counts(scene.clone(), &[], Some(&in_clone)).unwrap();
        assert_eq!(counts, (1, 0), "{}", setting.name);
        scene.assert_quiet(&setting, &scene.clone().join("sub"));
    }
}

#[test]
fn an_ordinary_clone_is_counted_as_git_status_does() {
    let commit = "git -c user.name=t -c user.email=t@invalid commit -q -m more";
    let lines = [
        String::new(),
        "touch -d 2001-01-01 src.txt".to_owned(),
        "echo two > src.txt; echo n > new.txt; mkdir d; echo n > d/a; echo n > d/b".to_owned(),
        format!("git mv src.txt moved.txt; {commit}; chmod +x moved.txt"),
        "git config core.fileMode false; chmod +x src.txt".to_owned(),
        "rm src.txt; ln -s nowhere src.txt; echo n > \"$(printf 'n\\377')\"".to_owned(),
        "echo out/ > .git/info/exclude; mkdir out; echo o > out/a; echo k > kept".to_owned(),
        format!("printf '*.txt text eol=crlf\\n*.bin filter=lfs\\n' > .gitattributes; printf 'one\\r\\n' > src.txt; echo b > a.bin; git add .gitattributes a.bin; {commit}; touch -d 2001-01-01 a.bin"),
        "git update-index --add --cacheinfo 160000,$(git rev-parse HEAD),sub; mkdir sub".to_owned(),
        "git checkout -q --detach; git rm -q --cached src.txt".to_owned(),
        "git checkout -q --orphan other".to_owned(),
        format!("git add -N .; echo x > x.txt; git add -N x.txt; {commit} --allow-empty || true"),
        "git pack-refs --all; git repack -qad".to_owned(),
    ];
    for line in lines {
        let scene = Scene::new();
        scene.shell(&line);
        let args = [
            "status",
            "--porcelain",
            "-z",
            "--untracked-files=all",
            "--no-renames",
        ];
        // The settings of the computer may give the filter of the scene a program.
        let done = Command::new("git")
            .args(args)
            .current_dir(scene.clone())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        let entries = done
            .stdout
            .split(|byte| *byte == 0)
            .filter(|entry| !entry.is_empty());
        let (untracked, tracked): (Vec<_>, Vec<_>) =
            entries.partition(|entry| entry.starts_with(b"??"));
        let found = scene.unfinished();
        if untracked.is_empty() && tracked.is_empty() {
            assert!(found.is_none(), "{line}: {found:?}");
            continue;
        }
        let count = |entries: Vec<_>| Value::Int(entries.len().to_string());
        assert_eq!(field(&found, "tracked"), &count(tracked), "{line}");
        assert_eq!(field(&found, "untracked"), &count(untracked), "{line}");
    }
}

#[test]
fn a_file_that_the_base_ignores_is_not_counted() {
    let scene = Scene::new();
    scene.shell("mkdir build; echo o > build/a");
    assert!(scene.unfinished().is_none());
    assert!(scene.unseen().is_none());
    scene.shell("echo n > new.txt");
    let found = scene.unfinished();
    assert_eq!(field(&found, "untracked"), &Value::Int("1".to_owned()));
}

/// What an earlier Controller left beside the clone does not stand in the way, and a link there is not
/// followed.
#[test]
fn a_view_that_is_left_is_replaced() {
    let scene = Scene::new();
    let place = scene.clone().parent().unwrap().join("clone-view");
    fs::create_dir(&place).unwrap();
    fs::write(place.join("HEAD"), "x").unwrap();
    assert!(scene.unfinished().is_none());
    let kept = scene.folder.write("kept/file", "x");
    std::os::unix::fs::symlink(kept.parent().unwrap(), &place).unwrap();
    assert!(scene.unfinished().is_none());
    assert!(kept.exists() && !place.exists());
}

#[test]
fn the_look_after_a_review_starts_no_program() {
    for setting in settings() {
        let name = setting.name;
        let scene = Scene::new();
        assert!(scene.after_check().is_empty(), "{name}");
        scene.shell(&format!("{}{EDIT}", setting.lines));
        let _ = fs::remove_file(ran(&scene.folder));
        let problems = scene.after_check();
        if name.ends_with("for missing objects") {
            assert!(problems[0].starts_with("git read-tree "), "{problems:?}");
        } else {
            assert_eq!(problems, ["changed or new path src.txt"], "{name}");
        }
        assert_eq!(scene.beside(), ["tree"], "{name}");
        scene.assert_quiet(&setting, scene.clone());

        let scene = Scene::new();
        nest(&scene.folder, scene.clone(), &setting.lines);
        assert_eq!(scene.after_check(), ["changed or new path sub/"], "{name}");
        scene.assert_quiet(&setting, &scene.clone().join("sub"));
    }
}

/// Settings that move the work tree or deny it do not steer the comparison of the files.
#[test]
fn the_settings_of_a_clone_do_not_steer_the_look_after_a_review() {
    for line in [
        "git config core.bare true",
        "git config core.worktree /nowhere",
    ] {
        for (edit, expected) in [("", &[][..]), (EDIT, &["changed or new path src.txt"])] {
            let scene = Scene::new();
            scene.shell(&format!("{edit}{line}"));
            assert_eq!(scene.after_check(), expected, "{line}");
        }
    }
}

#[test]
fn a_landing_starts_no_program_of_the_clone() {
    let commit = "echo w > work.txt; git add work.txt; \
                  git -c user.name=t -c user.email=t@invalid commit -q -m work";
    let landed = |scene: &Scene| {
        let request = Request {
            managed_root: &scene.root,
            prepared: &scene.prepared,
            runtime_root: &scene.runtime,
            job_id: "job1",
            worker_breach: false,
            surface: None,
        };
        land(&request, &mut |_| Ok(()), &Interrupts::never())
            .unwrap()
            .outcome
    };
    for setting in settings() {
        let name = setting.name;
        let scene = Scene::new();
        scene.shell(&format!("{commit}; {}{EDIT}", setting.lines));
        let _ = fs::remove_file(ran(&scene.folder));
        let refused = Outcome::Refused(Cause::CloneGitChanged);
        assert_eq!(landed(&scene), refused, "{name}");
        assert!(!scene.root.join("work.txt").exists(), "{name}");
        scene.assert_quiet(&setting, scene.clone());

        // Only the commits are read, so what is in the folder has no say.
        let scene = Scene::new();
        scene.shell(commit);
        nest(&scene.folder, scene.clone(), &setting.lines);
        assert_eq!(landed(&scene), Outcome::Landed, "{name}");
        scene.assert_quiet(&setting, &scene.clone().join("sub"));
    }
}

const STATE: &str = r#"{"work_items": {"wi-1": {"plan_path": "docs/ai-workflow/PLAN.md",
"registry_path": "docs/ai-workflow/registry/wi-1-registry.json", "mapping_path": "map.json"}}}"#;

/// A clone with the files of a work item, whose worker has ended.
struct Carry {
    folder: Folder,
    root: PathBuf,
    layout: WorkerLayout,
    set: CarrySet,
    block: Value,
}

impl Carry {
    fn new(role: &str) -> Self {
        let folder = Folder::new();
        let root = folder.path().join("managed");
        let layout = WorkerLayout::new(&folder.path().join("rt"), OsStr::new("job1"));
        let write = |name: &str, text: &str| folder.write(&format!("managed/{name}"), text);
        write(".gitignore", ".ai-review/\n");
        write("src.txt", "one\n");
        write("docs/ai-workflow/WORKFLOW_STATE.json", STATE);
        write("docs/ai-workflow/PLAN.md", "plan\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-q", "-m", "init"]);
        for name in ["REVIEW_REQUEST.md", "TEST_RESULTS.md", "CONTEXT_FILES.txt"] {
            write(&format!(".ai-review/wi-1/plan-inputs/{name}"), "in\n");
            write(&format!(".ai-review/wi-1/current/{name}"), "in\n");
        }
        let head = git(&root, &["rev-parse", "HEAD"]);
        let set = compute(&root, "wi-1", role, None).unwrap();
        let mut block = start_block(&set, &head, &head);
        let never = Interrupts::never();
        carry_in(&root, &layout, &set, &mut block, &mut |_| Ok(()), &never).unwrap();
        plant(&folder);
        Carry {
            folder,
            root,
            layout,
            set,
            block,
        }
    }

    /// The refusal of the checks, and of a recovery, which are the same. Nothing arrives and the clone stays.
    fn refusal(&self) -> (String, String) {
        let never = Interrupts::never();
        let ended = check_out(&self.root, &self.layout, &self.set, &self.block, &never);
        let checked = refusal(ended);
        let mut block = self.block.clone();
        let ended = recover::<CarryStop>(
            &self.root,
            &self.layout,
            &self.set,
            &mut block,
            true,
            &mut |_| Ok(()),
            None,
            || panic!("a write"),
            &never,
        );
        assert_eq!(refusal(ended), checked);
        assert_eq!(block, self.block);
        assert_eq!(git(&self.root, &["status", "--porcelain"]), "");
        assert!(self.layout.worktree().join("src.txt").exists());
        checked
    }
}

fn refusal<T: std::fmt::Debug>(ended: Result<T, CarryStop>) -> (String, String) {
    match ended {
        Err(CarryStop::Refused(error)) => (error.cause.name().to_owned(), error.message),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_carry_checks_the_clone_before_its_first_command() {
    for role in ["apply-plan-review", "apply-implementation-review"] {
        for setting in settings() {
            let name = setting.name;
            let scene = Carry::new(role);
            let clone = scene.layout.worktree();
            shell(&scene.folder, &clone, &format!("{}{EDIT}", setting.lines));
            let _ = fs::remove_file(ran(&scene.folder));
            let (cause, message) = scene.refusal();
            assert_eq!(cause, "clone_git_changed", "{name}");
            assert!(
                message.starts_with("the clone's .git changed: "),
                "{message}"
            );
            assert!(!has_run(&scene.folder), "{name}");

            for gitfile in ["", GITFILE] {
                let scene = Carry::new(role);
                let clone = scene.layout.worktree();
                nest(
                    &scene.folder,
                    &clone,
                    &format!("{}{gitfile}", setting.lines),
                );
                let (cause, message) = scene.refusal();
                assert_eq!(cause, "clone_git_changed", "{name}");
                assert!(!has_run(&scene.folder), "{name}");
                if gitfile.is_empty() {
                    let nested =
                        "the clone is not alone: the worktree holds a nested git entry (sub/.git)";
                    assert_eq!(message, nested, "{name}");
                }
            }
        }
    }
}

/// A folder that cannot be looked at may hold a repository.
#[test]
fn a_carry_refuses_a_clone_that_cannot_be_looked_at() {
    let scene = Carry::new("apply-plan-review");
    let closed = scene.layout.worktree().join("closed");
    fs::create_dir(&closed).unwrap();
    let mode = |mode: &str| {
        shell(
            &scene.folder,
            &scene.layout.worktree(),
            &format!("chmod {mode} closed"),
        )
    };
    mode("000");
    if fs::read_dir(&closed).is_err() {
        let (cause, message) = scene.refusal();
        assert_eq!(cause, "clone_git_changed");
        assert!(
            message.starts_with("the clone could not be read: [Errno 13]"),
            "{message}"
        );
    }
    mode("700");
}
