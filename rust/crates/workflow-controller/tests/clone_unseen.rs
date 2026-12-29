//! What a clone holds that neither its commits nor its `git status` show, and the folders of tools that do
//! not count.

mod scratch_repo;

use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use scratch_repo::{git, Folder};
use workflow_controller::codex_worker_landing::{runner, unfinished_work, unseen_work_with};
use workflow_controller::codex_worker_sandbox::WorkerLayout;
use workflow_controller::codex_worker_tree::{prepare, Options, Prepared};
use workflow_controller::gitrepo::{clone_refs, newly_ignored_paths};
use workflow_controller::value::{loads, Value};
use workflow_core::git::GitOutput;
use workflow_platform::process::Interrupts;

const TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n";

/// A clean clone of a repository with one commit, whose rules are `ign/`.
struct Scene {
    folder: Folder,
    runtime: PathBuf,
    prepared: Prepared,
}

type Unseen = (Option<Value>, Vec<String>);

impl Scene {
    /// `lines` run in the repository before its commit.
    fn of(lines: &str) -> Self {
        let folder = Folder::new();
        let (root, runtime) = (folder.path().join("managed"), folder.path().join("rt"));
        folder.write("managed/src.txt", "one\n");
        folder.write("managed/.gitignore", "ign/\n");
        git(&root, &["init", "-q", "--initial-branch=trunk"]);
        shell(&root, lines);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let base = git(&root, &["rev-parse", "HEAD"]);
        let layout = WorkerLayout::new(&runtime, OsStr::new("job1"));
        let (options, never) = (Options::default(), Interrupts::never());
        let prepared = prepare(&root, &layout, &base, &options, &never).unwrap();
        Scene {
            folder,
            runtime,
            prepared,
        }
    }

    fn clone(&self) -> &Path {
        &self.prepared.path
    }

    fn shell(&self, lines: &str) {
        shell(self.clone(), lines);
    }

    /// Commits what is changed, and gives the commit.
    fn commit(&self) -> String {
        git(self.clone(), &["add", "-A"]);
        git(self.clone(), &["commit", "-q", "-m", "more"]);
        git(self.clone(), &["rev-parse", "HEAD"])
    }

    fn unfinished(&self) -> Option<Value> {
        let never = Interrupts::never();
        unfinished_work(self.clone(), &self.runtime, "job1", &never).unwrap()
    }

    /// `tip` is what landed; `None` when there was nothing to land.
    fn unseen(&self, tip: Option<&str>) -> Unseen {
        let text = |text: &str| Value::Str(text.to_owned());
        let landing = Value::Dict(vec![
            ("base".into(), text(&self.prepared.base)),
            ("branch".into(), text(&self.prepared.branch)),
            ("tip".into(), tip.map_or(Value::None, text)),
        ]);
        let (clone, never) = (self.clone(), Interrupts::never());
        unseen_work_with(clone, &self.runtime, "job1", &landing, &runner, &never).unwrap()
    }

    fn assert_none(&self, tip: Option<&str>) {
        assert_eq!(self.unfinished(), None);
        assert_eq!(self.unseen(tip), (None, vec![]));
    }

    /// `left` is what the record says besides the path. A status shows nothing of it.
    fn assert_left(&self, tip: Option<&str>, left: &str, tools: &[&str], why: &str) {
        assert_eq!(self.unfinished(), None, "{why}");
        let (found, named) = self.unseen(tip);
        let path = self.clone().display();
        let wanted = loads(&format!(r#"{{"path": "{path}", {left}}}"#)).unwrap();
        assert_eq!(found, Some(wanted), "{why}");
        assert_eq!(named, tools, "{why}");
    }
}

fn shell(place: &Path, lines: &str) {
    let done = Command::new("sh")
        .args(["-ec", lines])
        .current_dir(place)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    let problem = String::from_utf8_lossy(&done.stderr);
    assert!(done.status.success(), "{lines}: {problem}");
}

/// Changes `src.txt` and writes its new times and size into the index, beside the old content.
const FORGED: &str = r#"
import hashlib, os, struct
name = "src.txt"
with open(name, "w") as handle:
    handle.write("two\n")
os.utime(name, (1, 1))
now = os.stat(name)
with open(".git/index", "rb") as handle:
    index = bytearray(handle.read()[:-20])
entry = index.index(name.encode()) - 62
values = (now.st_ctime_ns // 10**9, now.st_ctime_ns % 10**9, now.st_mtime_ns // 10**9, now.st_mtime_ns % 10**9,
          now.st_dev, now.st_ino, 0o100644, now.st_uid, now.st_gid, now.st_size)
struct.pack_into(">10I", index, entry, *(value & 0xffffffff for value in values))
with open(".git/index", "wb") as handle:
    handle.write(index + hashlib.sha1(index).digest())
"#;

fn forge(scene: &Scene) {
    let mut python = Command::new("python3");
    let done = python.args(["-B", "-c", FORGED]).current_dir(scene.clone());
    assert!(done.status().unwrap().success());
}

#[test]
fn a_change_that_the_index_describes_as_none() {
    let scene = Scene::of("");
    scene.assert_none(None);
    forge(&scene);
    let left = r#""refs": [], "unwatched": 0, "changed": 1, "ignored": 0"#;
    scene.assert_left(None, left, &[], "forged");
    // A path that is not watched is told once.
    git(
        scene.clone(),
        &["update-index", "--assume-unchanged", "src.txt"],
    );
    let left = r#""refs": [], "unwatched": 1, "changed": 0, "ignored": 0"#;
    scene.assert_left(None, left, &[], "not watched");
}

/// A status does not show such a change, whichever of the two marks the path has.
#[test]
fn a_tracked_path_that_the_index_does_not_watch() {
    let left = r#""refs": [], "unwatched": 1, "changed": 0, "ignored": 0"#;
    for flag in ["--skip-worktree", "--assume-unchanged"] {
        let scene = Scene::of("");
        git(scene.clone(), &["update-index", flag, "src.txt"]);
        scene.shell("echo changed > src.txt");
        scene.assert_left(None, left, &[], flag);
    }
}

#[test]
fn a_clean_clone_with_every_kind_of_file_holds_none() {
    let scene = Scene::of(
        r"printf 'one\r\ntwo\r\n' > crlf.txt; printf '$Id$\n' > ident.txt
        printf '\377\376o\000\n\000' > utf16.txt; printf '\377\000' > 'a name	'
        printf '#!/bin/sh\n' > run.sh; chmod +x run.sh; ln -s src.txt link
        printf 'version https://git-lfs.github.com/spec/v1\n' > a.bin
        git -c core.autocrlf=false add .
        git -c user.name=t -c user.email=t@invalid commit -q -m files
        printf '* text=auto\nident.txt ident\nutf16.txt text working-tree-encoding=UTF-16\n' > .gitattributes
        printf '*.bin filter=lfs -text\n' >> .gitattributes; git add .gitattributes
        git rm -q --cached utf16.txt; git add utf16.txt
        git -c user.name=t -c user.email=t@invalid commit -q -m attributes; git() { :; }",
    );
    let ident = fs::read(scene.clone().join("ident.txt")).unwrap();
    assert!(ident.starts_with(b"$Id: "));
    let ends = fs::read(scene.clone().join("crlf.txt")).unwrap();
    assert_eq!(ends, b"one\r\ntwo\r\n");
    scene.assert_none(None);
}

#[test]
fn a_file_that_a_rule_of_the_worker_ignores() {
    let left = |count| format!(r#""refs": [], "unwatched": 0, "changed": 0, "ignored": {count}"#);
    for (lines, count) in [
        (
            "mkdir -p .git/info; echo /a.txt > .git/info/exclude; echo a > a.txt",
            1,
        ),
        (
            "mkdir notes; echo '*' > notes/.gitignore; echo a > notes/a.txt",
            2,
        ),
        // The rule of the base stands in another file now, where it means more.
        (
            "mkdir -p sub/ign; echo a > sub/ign/a; echo 'a.*' > sub/.gitignore; echo sub/.gitignore >> .git/info/exclude; echo a > sub/a.x",
            2,
        ),
    ] {
        let scene = Scene::of("");
        scene.shell(lines);
        scene.assert_left(None, &left(count), &[], lines);
    }
    let scene = Scene::of("");
    scene.shell("echo '*.log' >> .gitignore");
    let tip = scene.commit();
    scene.shell("echo a > a.log");
    scene.assert_left(Some(&tip), &left(1), &[], "a committed rule");
}

/// The base ignores a file by the rules as Git takes them together, not by one of their lines.
#[test]
fn an_exception_that_was_removed_counts_as_a_rule_of_the_worker() {
    let scene = Scene::of("printf '*.log\\n!keep.log\\n' >> .gitignore");
    scene.shell("echo o > other.log");
    scene.assert_none(None);
    scene.shell("printf 'ign/\\n*.log\\n' > .gitignore");
    let tip = scene.commit();
    scene.shell("echo k > keep.log");
    let left = r#""refs": [], "unwatched": 0, "changed": 0, "ignored": 1"#;
    scene.assert_left(Some(&tip), left, &[], "removed");
}

#[test]
fn what_the_rules_of_the_base_ignore_does_not_count() {
    let scene = Scene::of(
        "printf '__pycache__/\\n.venv/\\nnode_modules/\\n*.o\\n' > .gitignore; mkdir web; echo dist > web/.gitignore",
    );
    scene.shell(
        "for name in __pycache__/a.pyc pkg/__pycache__/b.pyc .venv/pyvenv.cfg .venv/.gitignore \
         node_modules/left/index.js node_modules/left/.gitignore web/dist/a.js 'web/x y.o' \"$(printf '\\303\\251\\t.o')\" \
         \"$(printf 'n\\377.o')\" \"$(printf 'line\\nbreak.o')\"; do \
         mkdir -p \"$(dirname \"$name\")\"; echo '*' > \"$name\"; done",
    );
    scene.assert_none(None);
}

#[test]
fn a_commit_that_did_not_land() {
    let scene = Scene::of("");
    scene.shell("echo w > work.txt");
    let tip = scene.commit();
    git(scene.clone(), &["branch", "extra"]);
    scene.assert_none(Some(&tip));
    git(scene.clone(), &["checkout", "-q", "extra"]);
    scene.shell("echo m > more.txt");
    scene.commit();
    git(scene.clone(), &["checkout", "-q", &scene.prepared.branch]);
    let left = r#""refs": ["refs/heads/extra"], "unwatched": 0, "changed": 0, "ignored": 0"#;
    scene.assert_left(Some(&tip), left, &[], "another branch");
}

#[test]
fn a_folder_that_a_tool_marked_does_not_count_and_is_named() {
    let scene = Scene::of("");
    let tools = format!(
        "mkdir -p env/lib sub/.cache/v; echo home > env/pyvenv.cfg; echo '*' > env/.gitignore; echo a > env/lib/a.py
         printf '{TAG}' > sub/.cache/CACHEDIR.TAG; echo '*' > sub/.cache/.gitignore; echo c > sub/.cache/v/c"
    );
    scene.shell(&tools);
    assert_eq!(scene.unfinished(), None);
    let named = ["env", "sub/.cache"];
    assert_eq!(scene.unseen(None), (None, named.map(str::to_owned).into()));
    scene
        .shell("mkdir other; echo 'not the tag' > other/CACHEDIR.TAG; echo '*' > other/.gitignore");
    let left = r#""refs": [], "unwatched": 0, "changed": 0, "ignored": 2"#;
    scene.assert_left(None, left, &named, "another tag");
}

/// The place that a tool marked lies in the clone, and not behind a link of the worker.
#[test]
fn a_link_to_a_folder_of_a_tool_counts() {
    let scene = Scene::of("");
    let elsewhere = scene.folder.write("elsewhere/pyvenv.cfg", "home\n");
    std::os::unix::fs::symlink(elsewhere.parent().unwrap(), scene.clone().join("env")).unwrap();
    scene.shell("mkdir -p .git/info; echo /env > .git/info/exclude");
    let left = r#""refs": [], "unwatched": 0, "changed": 0, "ignored": 1"#;
    scene.assert_left(None, left, &[], "a link");
}

#[test]
fn more_paths_than_one_command_gets() {
    let scene = Scene::of("");
    scene.shell("mkdir many; echo '*' > many/.gitignore");
    for number in 0..1500 {
        fs::write(scene.clone().join(format!("many/{number}")), "").unwrap();
    }
    let left = r#""refs": [], "unwatched": 0, "changed": 0, "ignored": 1501"#;
    scene.assert_left(None, left, &[], "many");
}

#[test]
fn a_clone_that_cannot_be_read_is_left_with_the_reason() {
    let scene = Scene::of("");
    fs::write(scene.clone().join(".git/index"), "garbage").unwrap();
    let (found, tools) = scene.unseen(None);
    let of = |found: Option<Value>| found.unwrap().get("unreadable").unwrap().py_str().unwrap();
    let said = "git failed in the clone (exit 128): ";
    assert!(of(found).starts_with(said));
    assert_eq!(tools, [""; 0]);
    fs::remove_dir_all(scene.clone().join(".git")).unwrap();
    assert!(of(scene.unfinished()).starts_with(said));

    let landing = |place: &Path, block: &Value| {
        let never = Interrupts::never();
        unseen_work_with(place, &scene.runtime, "job1", block, &runner, &never).unwrap()
    };
    let block = loads(r#"{"base": null, "branch": "trunk"}"#).unwrap();
    let (found, _) = landing(scene.clone(), &block);
    assert_eq!(of(found), "the landing block is malformed");
    let gone = scene.folder.path().join("gone");
    assert_eq!(landing(&gone, &block), (None, vec![]));
}

/// `branch` and `base` name a commit in full. A `tip` that is there does too; without one there was nothing to land.
#[test]
fn the_block_of_a_landing_is_read_in_full() {
    let scene = Scene::of("");
    let look = |name: &str, value: Option<&str>| {
        let Prepared { base, branch, .. } = &scene.prepared;
        let mut block = vec![
            ("base".to_owned(), Value::Str(base.clone())),
            ("branch".to_owned(), Value::Str(branch.clone())),
            ("tip".to_owned(), Value::Str(base.clone())),
        ];
        block.retain(|(key, _)| key != name);
        block.extend(value.map(|value| (name.to_owned(), loads(value).unwrap())));
        let (clone, never) = (scene.clone(), Interrupts::never());
        let block = Value::Dict(block);
        unseen_work_with(clone, &scene.runtime, "job1", &block, &runner, &never).unwrap()
    };
    let digits = |count: usize| format!("\"{}\"", "a".repeat(count));
    for tip in ["null", "\"\"", "0", "0.0", "false", "[]", "{}"] {
        assert_eq!(look("tip", Some(tip)), (None, vec![]), "{tip}");
    }
    assert_eq!(look("tip", None), (None, vec![]));

    let lengths = [1, 39, 41, 50, 63, 65].map(digits);
    let mut refused: Vec<(&str, Option<&str>)> = vec![("base", None), ("branch", None)];
    refused.extend(["1", "true", "[0]", "\"main\"", "\" \""].map(|tip| ("tip", Some(tip))));
    refused.extend(["null", "\"\"", "0"].map(|base| ("base", Some(base))));
    refused.extend(["null", "\"\"", "0"].map(|branch| ("branch", Some(branch))));
    for name in ["base", "tip"] {
        refused.extend(lengths.iter().map(|id| (name, Some(id.as_str()))));
    }
    let upper = digits(40).to_uppercase();
    refused.push(("tip", Some(&upper)));
    let wanted = Value::Str("the landing block is malformed".to_owned());
    for (name, value) in refused {
        let (found, tools) = look(name, value);
        let said = found.as_ref().and_then(|found| found.get("unreadable"));
        assert_eq!(said, Some(&wanted), "{name}: {value:?}");
        assert_eq!(tools, [""; 0]);
    }
    // An id of either length is one. No commit has this one, so the branch is at something else.
    for id in [40, 64].map(digits) {
        let (found, _) = look("tip", Some(&id));
        assert!(found.unwrap().get("refs").is_some(), "{id}");
    }
}

#[test]
fn nothing_of_the_look_stays() {
    let scene = Scene::of("");
    scene.shell("mkdir env; echo home > env/pyvenv.cfg; echo '*' > env/.gitignore");
    let managed = scene.folder.path().join("managed");
    let status = || git(&managed, &["status", "--porcelain", "--ignored"]);
    let before = status();
    assert_eq!(scene.unfinished(), None);
    scene.unseen(None);
    assert_eq!(status(), before);
    let beside = fs::read_dir(scene.clone().parent().unwrap()).unwrap();
    let beside: Vec<_> = beside.map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(beside, ["tree"]);
}

/// Names that hold what separates the fields of an answer of Git.
const NAMES: [&[u8]; 11] = [
    b"run.log",
    b"run-12:30:45.log",
    b"d:5:x/run.log",
    b".gitignore:1:*.log",
    b"e/.gitignore:1:*.log",
    b"a\tb.log",
    b":1:\tb.log",
    b"a\nb.log",
    b"!lead.log",
    b"\xff:3:x.log",
    "a\u{2028}:4:b.log".as_bytes(),
];

fn put(scene: &Scene, name: &[u8]) {
    let path = scene.clone().join(OsStr::from_bytes(name));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "x\n").unwrap();
}

#[test]
fn a_name_never_makes_a_file_look_ignored_by_the_base() {
    let left = r#""refs": [], "unwatched": 0, "changed": 0, "ignored": 1"#;
    for name in NAMES {
        let scene = Scene::of("");
        scene.shell("printf 'ign/\\n*.log\\n' > .gitignore");
        let tip = scene.commit();
        put(&scene, name);
        scene.assert_left(Some(&tip), left, &[], &String::from_utf8_lossy(name));
    }
}

#[test]
fn a_name_never_makes_a_file_that_the_base_ignores_count() {
    let scene =
        Scene::of("echo '*.log' >> .gitignore; mkdir p:4:q; echo '*.tmp' > p:4:q/.gitignore");
    for name in NAMES
        .iter()
        .chain([&&b"p:4:q/a.tmp"[..], &&b"p:4:q/a:1:!b.tmp"[..]])
    {
        put(&scene, name);
    }
    scene.assert_none(None);
}

#[test]
fn an_exception_of_the_base_with_colons_in_a_name() {
    let left = r#""refs": [], "unwatched": 0, "changed": 0, "ignored": 1"#;
    for (folder, exception, name) in [
        (".", "keep*", "keep-1:2:3.log"),
        (".", "k:3:z.log", "k:3:z.log"),
        ("p:4:q", "keep.log", "p:4:q/keep.log"),
        (".gitignore:1:q", "keep.log", ".gitignore:1:q/keep.log"),
    ] {
        let rules =
            format!("mkdir -p {folder}; printf '*.log\\n!{exception}\\n' > {folder}/.gitignore");
        let scene = Scene::of(&rules);
        scene.assert_none(None);
        scene.shell(&format!("echo '*.log' > {folder}/.gitignore"));
        let tip = scene.commit();
        put(&scene, name.as_bytes());
        scene.assert_left(Some(&tip), left, &[], name);
    }
}

#[test]
fn a_ref_with_a_line_separator_in_its_name_is_one_ref() {
    let scene = Scene::of("");
    git(scene.clone(), &["branch", "a\u{2028}b"]);
    scene.assert_none(None);
    let refs = clone_refs(scene.clone(), None).unwrap();
    let own = format!("refs/heads/{}", scene.prepared.branch);
    assert!(refs.contains(&"refs/heads/a\u{2028}b".to_owned()) && refs.contains(&own));
    assert_eq!(refs.len(), 2, "{refs:?}");
    scene.shell("echo w > work.txt");
    let tip = scene.commit();
    git(scene.clone(), &["checkout", "-q", "a\u{2028}b"]);
    scene.shell("echo m > more.txt");
    scene.commit();
    git(scene.clone(), &["checkout", "-q", &scene.prepared.branch]);
    let left =
        "\"refs\": [\"refs/heads/a\u{2028}b\"], \"unwatched\": 0, \"changed\": 0, \"ignored\": 0";
    scene.assert_left(Some(&tip), left, &[], "another commit on it");
}

/// An answer that does not name each path in its place says nothing about any.
#[test]
fn an_answer_for_another_path_is_refused() {
    let scene = Scene::of("");
    scene.shell("echo '*' > .git/info/exclude; echo x > run.log");
    let layout = WorkerLayout::new(&scene.runtime, OsStr::new("job1"));
    let run = runner(&layout.base(), false);
    let folder = layout.base().join("rules");
    let said = |out: &'static [u8]| {
        let ask = move |_: &[OsString], _: &[u8]| {
            Ok(GitOutput {
                status: 0,
                stdout: out.to_vec(),
                stderr: Vec::new(),
            })
        };
        newly_ignored_paths(scene.clone(), &scene.prepared.base, &folder, &*run, &ask)
    };
    assert_eq!(said(b"\0\0\0./run.log\0").unwrap(), ["run.log"]);
    assert_eq!(said(b".gitignore\x001\0*\0./run.log\0").unwrap(), [""; 0]);
    for short in [&b""[..], b"\0\0\0./other\0", b"\0\0./run.log\0"] {
        assert!(said(short).is_err(), "{short:?}");
    }
}

#[test]
fn a_stash_a_replacement_and_a_head_elsewhere() {
    let git = "git -c user.name=t -c user.email=t@invalid";
    for (lines, named) in [
        (
            format!("echo changed > src.txt; {git} stash -q"),
            "refs/stash",
        ),
        (
            "git replace -f $(git hash-object -w .gitignore) HEAD:src.txt".to_owned(),
            "refs/replace/",
        ),
        ("git checkout -q --detach".to_owned(), "refs/heads/"),
    ] {
        let scene = Scene::of("");
        scene.assert_none(None);
        scene.shell(&lines);
        let (found, _) = scene.unseen(None);
        let found = found.expect(&lines);
        let Some(Value::List(refs)) = found.get("refs") else {
            panic!("{lines}: {found:?}");
        };
        let first = refs.first().expect(&lines).py_str().unwrap();
        assert!(first.starts_with(named), "{lines}: {found:?}");
    }
}

/// The variables that have [`a_clone_under_settings_that_name_a_filter`] do its work: the file in which
/// each filter that ran is named, and the filters that Git starts for a checkout and for a look at a file.
const FILTER_MARK: &str = "CLONE_UNSEEN_FILTER_MARK";
const FILTERS: &str = "CLONE_UNSEEN_FILTERS";

/// The repository holds a pointer file as Git LFS writes it, and settings name a filter for it: those of the
/// system or the person's own, as two programs, or with a `process`, which Git then starts in place of both.
/// The files of the settings are the test's, so this computer's have no say, and each scene runs in a
/// process of its own, because the settings are read from the environment.
#[test]
fn settings_that_name_a_filter_are_not_run_for_a_clone() {
    let mut problems = String::new();
    for place in ["GIT_CONFIG_SYSTEM", "GIT_CONFIG_GLOBAL"] {
        for (with_process, filters) in [(false, "smudge clean"), (true, "process process")] {
            let folder = Folder::new();
            let mark = folder.path().join("filtered");
            let ran = |filter: &str| format!("echo {filter} >> '{}'", mark.display());
            let mut settings = format!(
                "[filter \"lfs\"]\nclean = \"{}; cat\"\nsmudge = \"{}; echo data\"\nrequired = true\n",
                ran("clean"),
                ran("smudge")
            );
            if with_process {
                // It does not speak the protocol: Git has to start it to find that out.
                settings += &format!("process = \"{}; exit 1\"\n", ran("process"));
            }
            let settings = folder.write("settings", settings);
            let mut own = Command::new(std::env::current_exe().unwrap());
            own.args([
                "--exact",
                "a_clone_under_settings_that_name_a_filter",
                "--nocapture",
            ]);
            for name in [
                "GIT_CONFIG_NOSYSTEM",
                "GIT_CONFIG_COUNT",
                "GIT_CONFIG_PARAMETERS",
            ] {
                own.env_remove(name);
            }
            let done = own
                .env("GIT_CONFIG_SYSTEM", "/dev/null")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env(place, &settings)
                .env(FILTER_MARK, &mark)
                .env(FILTERS, filters)
                .output()
                .unwrap();
            let said = String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned();
            if !done.status.success() || !said.contains("1 passed") {
                problems += &format!("{place}, {filters}: {said}\n");
            }
        }
    }
    assert!(problems.is_empty(), "{problems}");
}

/// Does nothing on its own: [`settings_that_name_a_filter_are_not_run_for_a_clone`] runs it.
#[test]
fn a_clone_under_settings_that_name_a_filter() {
    let Some(mark) = std::env::var_os(FILTER_MARK).map(PathBuf::from) else {
        return;
    };
    let filters = std::env::var(FILTERS).unwrap();
    let (for_a_checkout, for_a_look) = filters.split_once(' ').unwrap();
    let none_ran = |what: &str| {
        let ran = fs::read_to_string(&mark).unwrap_or_default();
        assert!(ran.is_empty(), "{what}: a filter ran: {ran}");
    };
    // The same settings do start the filter for a Git of the person, so the scene is one where it could run.
    let runs_for_the_person = |args: &[&OsStr], filter: &str| {
        let mut own = Command::new("git");
        let done = own.args(args).env("GIT_OPTIONAL_LOCKS", "0").output();
        let ran = fs::read_to_string(&mark).unwrap_or_default();
        let problem = String::from_utf8_lossy(&done.unwrap().stderr).into_owned();
        let is_it = !ran.is_empty() && ran.lines().all(|line| line == filter);
        assert!(is_it, "{args:?}: not {filter}, but {ran:?}: {problem}");
        fs::remove_file(&mark).unwrap();
    };

    let scene = Scene::of(
        "printf '*.bin filter=lfs diff=lfs merge=lfs -text\\n' > .gitattributes
        printf 'version https://git-lfs.github.com/spec/v1\\noid sha256:%064d\\nsize 4\\n' 0 > a.bin",
    );
    none_ran("the clone is made");
    let managed = scene.folder.path().join("managed");
    let pointer = fs::read(managed.join("a.bin")).unwrap();
    assert_eq!(fs::read(scene.clone().join("a.bin")).unwrap(), pointer);
    let own = scene.folder.path().join("own");
    let clone = ["clone".as_ref(), "-q".as_ref(), managed.as_os_str()];
    runs_for_the_person(&[&clone[..], &[own.as_os_str()]].concat(), for_a_checkout);

    // At another time, a look has to read the file again.
    scene.shell("touch -d 2001-01-01 a.bin");
    scene.assert_none(None);
    none_ran("the look at the clone");
    let place = scene.clone().as_os_str();
    let status = ["-C".as_ref(), place, "status".as_ref()];
    runs_for_the_person(&status, for_a_look);

    // A clone with a change is kept. The size is the same, so Git has to read the file.
    scene.shell("sed -i 's/size 4/size 5/' a.bin; touch -d 2001-01-02 a.bin");
    let is_kept = || scene.unfinished().is_some() && scene.unseen(None).0.is_some();
    assert!(is_kept(), "a change");
    none_ran("the look at a clone that is kept");
    runs_for_the_person(&status, for_a_look);

    // So is one whose `.git` is a file that points elsewhere, before Git looks at any file.
    fs::rename(
        scene.clone().join(".git"),
        scene.clone().join("../elsewhere"),
    )
    .unwrap();
    fs::write(scene.clone().join(".git"), "gitdir: ../elsewhere\n").unwrap();
    assert!(is_kept(), "a file as `.git`");
    none_ran("a clone with a file as `.git`");
    runs_for_the_person(&status, for_a_look);
}
