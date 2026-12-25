//! Tests of the Controller's `test_milestone_branch.py`, `test_pull_request_lifecycle.py` and
//! `test_forge_adapter.py` for `milestone_branch`, with the same names. The parity cases `c15b-*`
//! and `c15c-*` compare the steps themselves, their processes and their stops with Python.
//!
//! Every repository is a temporary one without a remote, and nothing here starts `gh`.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use workflow_controller::decision::{
    branch_human_gate, BranchGate, HumanGate, BRANCH_GATE_PHASE, BRANCH_GATE_TEXTS,
    BRANCH_GATE_TEXTS_SQUASH, SELECTED_COMMANDS,
};
use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::forge::{GhForge, PullRequest};
use workflow_controller::gitrepo::{self, Environment, Runner};
use workflow_controller::milestone_branch::{self as mb, AcceptanceSearch, BranchError, Context};
use workflow_controller::runtime;
use workflow_controller::value::{loads, Value};
use workflow_core::git::GitOutput;
use workflow_core::pyfmt::conv::PyInt;
use workflow_core::temp::{SystemTempRoot, TempRoot};

const WID: &str = "demo-milestone";
const BRANCH: &str = "milestone/demo-milestone";
const TITLE: &str = "feat: add the thing";
const KEY: &str = "key";

/// A temporary directory with a repository `repo` on one commit and a runtime root.
struct Scene {
    root: PathBuf,
    env: Environment,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Scene {
    fn new() -> Self {
        let root = SystemTempRoot.make_dir("milestone-branch-test-").unwrap();
        let root = root.canonicalize().unwrap();
        let mut env = Environment::new();
        for (name, value) in [
            ("PATH", std::env::var_os("PATH").unwrap()),
            ("HOME", root.clone().into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", root.join("config").into_os_string()),
        ] {
            env.insert(name.into(), value);
        }
        fs::create_dir(root.join("repo")).unwrap();
        let scene = Scene { root, env };
        scene.git(&["init", "-q", "--initial-branch=main"]);
        scene.git(&["config", "user.email", "dev@example.invalid"]);
        scene.git(&["config", "user.name", "Dev"]);
        scene.write("README.md", "base\n");
        scene.commit("base");
        scene
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn runtime(&self) -> PathBuf {
        self.root.join("runtime")
    }

    fn try_git(&self, args: &[&str], more: &[(&str, &str)]) -> Option<String> {
        let done = Command::new("git")
            .args(args)
            .current_dir(self.repo())
            .env_clear()
            .envs(&self.env)
            .envs(more.iter().copied())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let out = String::from_utf8(done.stdout).unwrap();
        done.status.success().then(|| out.trim_end().to_owned())
    }

    fn git(&self, args: &[&str]) -> String {
        self.try_git(args, &[])
            .unwrap_or_else(|| panic!("git {args:?}"))
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.repo().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "--cleanup=verbatim", "-m", message]);
        self.head()
    }

    fn real_runner(
        &self,
    ) -> impl Fn(&[OsString]) -> Result<GitOutput, workflow_core::git::GitError> {
        gitrepo::subprocess_runner(Some(self.env.clone()), None)
    }

    fn context(&self) -> Context<'static> {
        let mut ctx = Context::new(self.repo(), self.runtime());
        ctx.runner = Some(Box::new(self.real_runner()));
        ctx
    }

    fn record_path(&self) -> PathBuf {
        self.runtime().join(mb::record_rel(KEY, WID))
    }

    fn seed(&self, record: &Value) {
        runtime::write_json(&self.runtime(), mb::record_rel(KEY, WID), record).unwrap();
    }

    fn write_record(&self, record: &Value) -> Result<Value, BranchError> {
        mb::write_record(&self.runtime(), KEY, record, "t")
    }
}

fn record(state: &str, more: &str) -> Value {
    let text = format!(
        r#"{{"schema_version": 1, "work_item_id": "{WID}", "branch": "{BRANCH}", "trunk": "main",
            "state": "{state}", "binding_generation": 1, "pr": null{more}}}"#
    );
    loads(&text).unwrap()
}

fn refusal<T: std::fmt::Debug>(result: Result<T, BranchError>, kind: ErrorKind) -> ControllerError {
    match result {
        Err(BranchError::Refused(error)) if error.kind == kind => error,
        other => panic!("not a refusal: {other:?}"),
    }
}

fn text(value: &str) -> Value {
    Value::Str(value.to_owned())
}

// ---------------------------------------------------------------- StateModelTest

const EXPECTED_TRANSITIONS: &[(&str, &str)] = &[
    ("", "BRANCH_PLANNED"),
    ("", "BRANCH_BOUND"),
    ("BRANCH_PLANNED", "BRANCH_BOUND"),
    ("BRANCH_BOUND", "PR_PLANNED"),
    ("BRANCH_BOUND", "MERGED"),
    ("BRANCH_BOUND", "MERGED_BEFORE_ACCEPTANCE"),
    ("PR_PLANNED", "BRANCH_BOUND"),
    ("PR_PLANNED", "MERGED"),
    ("PR_PLANNED", "MERGED_BEFORE_ACCEPTANCE"),
    ("PR_PLANNED", "PR_OPEN"),
    ("PR_PLANNED", "PR_CLOSED_UNMERGED"),
    ("PR_PLANNED", "MERGED_REWRITTEN"),
    ("PR_OPEN", "READY"),
    ("PR_OPEN", "PR_CLOSED_UNMERGED"),
    ("READY", "PR_CLOSED_UNMERGED"),
    ("PR_OPEN", "MERGED"),
    ("PR_OPEN", "MERGED_REWRITTEN"),
    ("PR_OPEN", "MERGED_BEFORE_ACCEPTANCE"),
    ("READY", "MERGED"),
    ("READY", "MERGED_REWRITTEN"),
    ("READY", "MERGED_BEFORE_ACCEPTANCE"),
    ("PR_CLOSED_UNMERGED", "PR_OPEN"),
    ("PR_CLOSED_UNMERGED", "MERGED"),
    ("PR_CLOSED_UNMERGED", "MERGED_REWRITTEN"),
    ("PR_CLOSED_UNMERGED", "MERGED_BEFORE_ACCEPTANCE"),
    ("PR_CLOSED_UNMERGED", "BRANCH_BOUND"),
    ("MERGED_BEFORE_ACCEPTANCE", "BRANCH_BOUND"),
    ("PR_CLOSED_UNMERGED", "ABANDONED"),
    ("MERGED_BEFORE_ACCEPTANCE", "ABANDONED"),
    ("BRANCH_PLANNED", "ABANDONED"),
    ("BRANCH_BOUND", "ABANDONED"),
    ("MERGED", "CLOSED"),
    ("PR_PLANNED", "MERGED_SQUASHED"),
    ("PR_OPEN", "MERGED_SQUASHED"),
    ("READY", "MERGED_SQUASHED"),
    ("PR_CLOSED_UNMERGED", "MERGED_SQUASHED"),
    ("MERGED_SQUASHED", "CLOSED"),
];

#[test]
fn every_state_is_in_exactly_one_class() {
    assert_eq!(mb::STATES.len(), 12);
    assert!(mb::NON_TERMINAL_STATES.contains(&mb::MERGED_SQUASHED));
    let classes = [
        mb::NON_TERMINAL_STATES,
        mb::REFUSAL_STATES,
        mb::TERMINAL_STATES,
    ];
    for state in mb::STATES {
        let holding = classes.iter().filter(|class| class.contains(state));
        assert_eq!(holding.count(), 1, "{state}");
    }
    let all: BTreeSet<_> = classes.concat().into_iter().collect();
    assert_eq!(all, mb::STATES.iter().copied().collect());
}

#[test]
fn the_writer_accepts_exactly_the_table() {
    let table: BTreeSet<_> = mb::transitions()
        .map(|(source, target)| (source.unwrap_or(""), target))
        .collect();
    let expected: BTreeSet<_> = EXPECTED_TRANSITIONS.iter().copied().collect();
    assert_eq!(table, expected);
    let scene = Scene::new();
    let path = scene.record_path();
    for source in [""].iter().chain(mb::STATES) {
        for target in mb::STATES {
            let _ = fs::remove_file(&path);
            if !source.is_empty() {
                scene.seed(&record(source, ""));
            }
            let before = fs::read(&path).ok();
            let written = scene.write_record(&record(target, r#", "merged_head": "c""#));
            if source == target || expected.contains(&(*source, *target)) {
                written.unwrap();
                let read = mb::read_record(&scene.runtime(), KEY, WID)
                    .unwrap()
                    .unwrap();
                assert_eq!(read.get("state"), Some(&text(target)));
            } else {
                refusal(written, ErrorKind::BranchBindingError);
                assert_eq!(fs::read(&path).ok(), before, "{source} -> {target}");
            }
        }
    }
}

#[test]
fn a_same_state_rewrite_is_accepted_including_merged_rewritten() {
    let scene = Scene::new();
    scene.seed(&record(mb::MERGED_REWRITTEN, ""));
    let shown = record(mb::MERGED_REWRITTEN, r#", "rewrite_gate_shown": true"#);
    scene.write_record(&shown).unwrap();
    let read = mb::read_record(&scene.runtime(), KEY, WID)
        .unwrap()
        .unwrap();
    assert_eq!(read.get("rewrite_gate_shown"), Some(&Value::Bool(true)));
}

#[test]
fn a_malformed_record_refuses() {
    let scene = Scene::new();
    fs::create_dir_all(scene.record_path().parent().unwrap()).unwrap();
    fs::write(
        scene.record_path(),
        r#"{"schema_version": 1, "state": "NOPE"}"#,
    )
    .unwrap();
    let found = mb::live_records(&scene.runtime(), KEY);
    refusal(found, ErrorKind::BranchBindingError);
}

#[test]
fn an_interrupted_rename_aside_is_completed_not_repeated() {
    let scene = Scene::new();
    scene.seed(&record(mb::ABANDONED, ""));
    let live = scene.record_path();
    let aside = live.with_file_name(format!("{WID}.abandoned-1.json"));
    fs::copy(&live, aside).unwrap();
    mb::retire_abandoned(&scene.runtime(), KEY, WID).unwrap();
    assert!(!live.exists());
    let found = mb::abandoned_records(&scene.runtime(), KEY, WID).unwrap();
    let numbers: Vec<_> = found.into_iter().map(|(n, _)| n).collect();
    assert_eq!(numbers, [PyInt::from_u64(1)]);
}

// ------------------------------------------------------------ AcceptanceCommitTest

/// Writes the Workflow state with the work item and its remediation child.
fn state(scene: &Scene, phase: &str, child: &str) {
    let items = format!(
        r#"{{"work_items": {{"{WID}": {{"phase": "{phase}"}}, "wi-child": {{"phase": "{child}",
            "parent_work_item_id": "{WID}"}}}}}}"#
    );
    scene.write(mb::STATE_REL_PATH, &items);
}

#[test]
fn a_child_acceptance_is_not_the_parents() {
    let scene = Scene::new();
    let start = scene.head();
    state(&scene, "IMPLEMENTING", "IMPLEMENTING");
    scene.commit("Approve");
    state(&scene, "IMPLEMENTING", "MILESTONE_COMPLETE");
    scene.commit("Accept child\n\nWorkflow-Work-Item: wi-child\n");
    state(&scene, "MILESTONE_COMPLETE", "MILESTONE_COMPLETE");
    let accepted = scene.commit(&format!("Accept\n\nWorkflow-Work-Item: {WID}\n"));
    let found = mb::find_acceptance_commit(&scene.context(), WID, &start, &accepted).unwrap();
    let expected = AcceptanceSearch {
        commit: Some(accepted),
        untrailered: None,
    };
    assert_eq!(found, expected);
}

#[test]
fn an_untrailered_completion_is_named() {
    let scene = Scene::new();
    let start = scene.head();
    state(&scene, "MILESTONE_COMPLETE", "IMPLEMENTING");
    let commit = scene.commit("Set complete by hand");
    let found = mb::find_acceptance_commit(&scene.context(), WID, &start, &commit).unwrap();
    let expected = AcceptanceSearch {
        commit: None,
        untrailered: Some(commit),
    };
    assert_eq!(found, expected);
}

// ------------------------------------------------------------------- PlanTitleTest

fn plan_text(titles: &[&str]) -> String {
    let lines = titles
        .iter()
        .map(|title| format!("Pull request title: `{title}`\n"));
    format!("# Plan\n\n{}\nThe plan.\n", lines.collect::<String>())
}

#[test]
fn exactly_one_well_formed_line_declares_the_title() {
    assert_eq!(
        mb::plan_title(plan_text(&[TITLE]).as_bytes()),
        Ok(TITLE.as_bytes())
    );
    for plan in [
        &*plan_text(&[]),
        &*plan_text(&[TITLE, TITLE]),
        "Pull request title: `feat: a `b` c`\n",
        "Pull request title: `feat: a\n",
        "Pull request title: feat: a\n",
        "Pull request title: `feat: a` (draft)\n",
        "Pull request title: ``\n",
        " Pull request title: `feat: a`\n",
    ] {
        assert!(mb::plan_title(plan.as_bytes()).is_err(), "{plan}");
    }
}

/// The header of the Controller's plan `CONTROLLER_SQUASH_MERGE_TAG_VERSIONING_PLAN.md`, and a line
/// of its text that only speaks of the declaration.
#[test]
fn the_plans_own_header_declares_a_valid_title() {
    let title = "feat: squash merges with release versions derived from pull request titles";
    let plan = format!(
        "# Plan\n\nPull request title: `{title}`\n\n\
         ``Pull request title: `<Conventional Commit>` `` (at the start of a line, the title in \
         backticks),\n"
    );
    assert_eq!(mb::plan_title(plan.as_bytes()), Ok(title.as_bytes()));
}

// -------------------------------------------------------------- VerifiedSquashTest

/// `main` at `base`, the milestone branch with the head `h`, and the merge commit made on `main`.
struct Merge {
    scene: Scene,
    base: String,
    h: String,
}

fn numbered(title: &str) -> String {
    format!("{title} (#7)")
}

impl Merge {
    fn new() -> Self {
        let scene = Scene::new();
        let base = scene.head();
        scene.git(&["switch", "-q", "-c", BRANCH]);
        scene.write("a.txt", "a\n");
        scene.commit("first");
        scene.write("b.txt", "b\n");
        let h = scene.commit("second");
        scene.git(&["switch", "-q", "main"]);
        Merge { scene, base, h }
    }

    fn reset(&self) {
        self.scene.git(&["reset", "-q", "--hard", &self.base]);
    }

    /// GitHub's "Squash and merge" of `h` onto `main`.
    fn squash(&self, message: &str, extra: bool, env: &[(&str, &str)]) -> String {
        self.scene.git(&["merge", "-q", "--squash", &self.h]);
        if extra {
            self.scene.write("smuggled.txt", "not reviewed\n");
            self.scene.git(&["add", "-A"]);
        }
        let commit = ["commit", "-q", "--cleanup=verbatim", "-m", message];
        self.scene.try_git(&commit, env).unwrap();
        self.scene.head()
    }

    fn verify(
        &self,
        m: Option<&str>,
        title: &str,
        trunk: &str,
        runner: Box<Runner<'_>>,
    ) -> Result<bool, BranchError> {
        let mut ctx = Context::new(self.scene.repo(), self.scene.runtime());
        ctx.runner = Some(runner);
        let pr = PullRequest {
            number: PyInt::from_u64(7),
            state: "MERGED".to_owned(),
            is_draft: false,
            head_ref: BRANCH.to_owned(),
            head_oid: self.h.clone(),
            base_ref: "main".to_owned(),
            is_cross_repository: false,
            url: "https://github.com/o/r/pull/7".to_owned(),
            merged_at: Some("2026-09-29T00:00:00Z".to_owned()),
            merge_commit: m.map(str::to_owned),
            title: title.to_owned(),
            body: String::new(),
            merge_state: String::new(),
        };
        mb::verified_squash(&ctx, &record(mb::READY, ""), &pr, &self.h, trunk)
    }

    fn verified(&self, m: &str) -> bool {
        let trunk = self.scene.head();
        self.verify(Some(m), TITLE, &trunk, self.new_git()).unwrap()
    }

    /// The real Git, with a stand-in for `git merge-tree --write-tree` where it is too old.
    fn new_git(&self) -> Box<Runner<'_>> {
        let real = self.scene.real_runner();
        let version = gitrepo::git_version(&self.scene.repo(), Some(&real)).unwrap();
        if version >= mb::MERGE_TREE_MIN_GIT {
            return Box::new(real);
        }
        Box::new(move |argv| match argv[3].to_str() {
            Some("version") => Ok(output(0, "git version 2.38.0\n")),
            Some("merge-tree") => {
                let commits: Vec<&str> = argv[argv.len() - 2..]
                    .iter()
                    .map(|commit| commit.to_str().unwrap())
                    .collect();
                Ok(self.merge_tree(commits[0], commits[1]))
            }
            _ => real(argv),
        })
    }

    fn merge_tree(&self, ours: &str, theirs: &str) -> GitOutput {
        let base = self.scene.git(&["merge-base", ours, theirs]);
        let index = self.scene.root.join("index");
        let _ = fs::remove_file(&index);
        let env = [("GIT_INDEX_FILE", index.to_str().unwrap())];
        let read = ["read-tree", "-i", "-m", "--aggressive", &base, ours, theirs];
        self.scene.try_git(&read, &env).unwrap();
        match self.scene.try_git(&["write-tree"], &env) {
            Some(tree) => output(0, &format!("{tree}\n")),
            None => output(1, &format!("{ours}\n100644 {ours} 1\ta.txt\n")),
        }
    }

    fn move_trunk(&self, name: &str, text: &str) {
        self.scene.write(name, text);
        self.scene.commit("main moved");
    }
}

fn output(status: i32, stdout: &str) -> GitOutput {
    GitOutput {
        status,
        stdout: stdout.as_bytes().to_vec(),
        stderr: Vec::new(),
    }
}

#[test]
fn a_squash_with_the_title_and_number_is_verified() {
    let merge = Merge::new();
    let message = format!("{}\n\nMilestone body\n", numbered(TITLE));
    assert!(merge.verified(&merge.squash(&message, false, &[])));
}

#[test]
fn no_merge_commit_or_one_off_the_trunk_is_not_verified() {
    let merge = Merge::new();
    let none = merge.verify(None, TITLE, &merge.base, merge.new_git());
    assert!(!none.unwrap());
    assert!(!merge.verified(&"0".repeat(40)));
    let m = merge.squash(&numbered(TITLE), false, &[]);
    merge.reset();
    let off = merge.verify(Some(&m), TITLE, &merge.base, merge.new_git());
    assert!(!off.unwrap());
}

#[test]
fn a_two_parent_merge_is_not_verified() {
    let merge = Merge::new();
    let message = numbered(TITLE);
    let argv = ["merge", "-q", "--no-ff", "-m", &message, &merge.h];
    merge.scene.git(&argv);
    assert!(!merge.verified(&merge.scene.head()));
}

#[test]
fn the_subject_must_be_the_title_with_the_number() {
    let merge = Merge::new();
    for message in [
        TITLE,
        &format!("{TITLE} (#8)"),
        "fix: another (#7)",
        &format!("{TITLE}  (#7)"),
    ] {
        merge.reset();
        let m = merge.squash(message, false, &[]);
        assert!(!merge.verified(&m), "{message}");
        let renamed = merge.verify(Some(&m), "feat: renamed", &m, merge.new_git());
        assert!(!renamed.unwrap());
    }
}

#[test]
fn a_different_tree_is_not_verified() {
    let merge = Merge::new();
    assert!(!merge.verified(&merge.squash(&numbered(TITLE), true, &[])));
}

#[test]
fn a_rebase_is_not_verified() {
    let merge = Merge::new();
    let range = format!("{}..{}", merge.base, merge.h);
    merge.scene.git(&["cherry-pick", &range]);
    let m = merge.scene.head();
    assert!(!merge.verified(&m));
    let second = merge.verify(Some(&m), "second", &m, merge.new_git());
    assert!(!second.unwrap());
}

#[test]
fn a_one_commit_rebase_titled_like_the_pull_request_is_not_verified() {
    let mut merge = Merge::new();
    for subject in [TITLE, &numbered(TITLE)] {
        merge.reset();
        merge.scene.git(&["switch", "-q", "-C", "one", &merge.base]);
        merge.scene.write("one.txt", "one\n");
        merge.h = merge.scene.commit(subject);
        merge.scene.git(&["switch", "-q", "main"]);
        merge.scene.git(&["cherry-pick", &merge.h]);
        let m = merge.scene.head();
        // The parent and the tree of a squash: the subject or the identity tells them apart.
        let repo = merge.scene.repo();
        let real = merge.scene.real_runner();
        let parents = gitrepo::commit_parents(&repo, &m, Some(&real)).unwrap();
        assert_eq!(parents, [merge.base.as_str()]);
        let tree = |commit: &str| gitrepo::tree_of(&repo, commit, Some(&real)).unwrap();
        assert_eq!(tree(&m), tree(&merge.h));
        assert!(!merge.verified(&m), "{subject}");
    }
}

#[test]
fn a_squash_given_the_heads_identity_is_not_verified() {
    let mut merge = Merge::new();
    merge.scene.git(&["switch", "-q", BRANCH]);
    merge.scene.write("c.txt", "c\n");
    merge.h = merge.scene.commit(&numbered(TITLE));
    merge.scene.git(&["switch", "-q", "main"]);
    let argv = ["show", "-s", "--format=%at", &merge.h];
    let seconds: i64 = merge.scene.git(&argv).parse().unwrap();
    let message = format!("{}\n", numbered(TITLE));
    // One second later, the same squash is verified.
    for (date, expected) in [(seconds, false), (seconds + 1, true)] {
        merge.reset();
        let date = format!("{date} +0000");
        let who = [
            ("GIT_AUTHOR_NAME", "Dev"),
            ("GIT_AUTHOR_EMAIL", "dev@example.invalid"),
            ("GIT_AUTHOR_DATE", &*date),
        ];
        let m = merge.squash(&message, false, &who);
        assert_eq!(merge.verified(&m), expected);
    }
}

#[test]
fn the_integration_path_compares_with_merge_tree() {
    let merge = Merge::new();
    merge.move_trunk("trunk.txt", "trunk\n");
    let m = merge.squash(&numbered(TITLE), false, &[]);
    assert!(merge.verified(&m));
    merge.scene.git(&["reset", "-q", "--hard", "HEAD~1"]);
    assert!(!merge.verified(&merge.squash(&numbered(TITLE), true, &[])));
}

/// A squash whose conflict in `a.txt` a person resolved with `text`.
fn resolved(merge: &Merge, text: &str) -> String {
    merge.move_trunk("a.txt", "trunk's a\n");
    let failed = merge.scene.try_git(
        &[
            "-c",
            "merge.marker.driver=false",
            "merge",
            "--squash",
            &merge.h,
        ],
        &[],
    );
    assert_eq!(failed, None);
    merge.scene.write("a.txt", text);
    merge.scene.commit(&numbered(TITLE))
}

#[test]
fn an_integration_conflict_is_not_verified() {
    let merge = Merge::new();
    assert!(!merge.verified(&resolved(&merge, "resolved\n")));
}

#[test]
fn a_configured_merge_driver_is_never_run() {
    let merge = Merge::new();
    let marker = merge.scene.root.join("driver-ran");
    let driver = format!("touch {}; cp %B %A", marker.display());
    merge.scene.git(&["config", "merge.marker.driver", &driver]);
    let attributes = merge.scene.repo().join(".git/info/attributes");
    fs::create_dir_all(attributes.parent().unwrap()).unwrap();
    fs::write(attributes, "*.txt merge=marker\n").unwrap();
    let m = resolved(&merge, "a\n");
    let real = merge.scene.real_runner();
    let runner: Box<Runner> = Box::new(move |argv| {
        assert_ne!(argv[3], "merge-tree");
        real(argv)
    });
    assert!(!merge.verify(Some(&m), TITLE, &m, runner).unwrap());
    assert!(!marker.exists());
}

#[test]
fn an_old_git_or_a_failing_merge_tree_refuses_on_the_integration_path() {
    let merge = Merge::new();
    let old = || -> Box<Runner> {
        let real = merge.scene.real_runner();
        Box::new(move |argv| match argv[3].to_str() {
            Some("version") => Ok(output(0, "git version 2.37.9\n")),
            _ => real(argv),
        })
    };
    let m = merge.squash(&numbered(TITLE), false, &[]);
    // The ordinary path needs neither.
    assert!(merge.verify(Some(&m), TITLE, &m, old()).unwrap());

    merge.reset();
    merge.move_trunk("trunk.txt", "trunk\n");
    let m = merge.squash(&numbered(TITLE), false, &[]);
    let error = refusal(
        merge.verify(Some(&m), TITLE, &m, old()),
        ErrorKind::BranchBindingError,
    );
    assert!(error.message.contains("2.38"), "{}", error.message);
    assert!(error.message.contains("2.37.9"), "{}", error.message);
    let new = merge.new_git();
    let broken: Box<Runner> = Box::new(move |argv| match argv[3].to_str() {
        Some("merge-tree") => Ok(output(128, "")),
        _ => new(argv),
    });
    refusal(
        merge.verify(Some(&m), TITLE, &m, broken),
        ErrorKind::GitOperationError,
    );
}

// -------------------------------------------------------------------- GateTextTest

fn human(code: &str, message: &str, exits: &[String], merge_method: &str) -> HumanGate {
    let gate = BranchGate {
        code,
        work_item_id: Some(WID),
        message,
        exits,
        merge_method,
    };
    branch_human_gate("/repo", &gate, BRANCH_GATE_PHASE).unwrap()
}

#[test]
fn every_gate_has_a_human_gate_text() {
    let texts: BTreeSet<_> = BRANCH_GATE_TEXTS.iter().map(|(code, _)| *code).collect();
    assert_eq!(texts, mb::gate_codes().collect());
    let exits = ["re-run the step once the checks finish".to_owned()];
    let gate = human(
        mb::GATE_CHECKS_PENDING,
        "pull request #1 has no checks reported yet",
        &exits,
        "merge",
    );
    assert_eq!(gate.work_item_id, text(WID));
    assert_eq!(gate.phase, BRANCH_GATE_PHASE);
    assert!(gate.what_is_required.contains("checks_pending"));
    assert_eq!(gate.safe_resume_command, exits[0]);
    let unknown = BranchGate {
        code: "nope",
        work_item_id: None,
        message: "x",
        exits: &[],
        merge_method: "merge",
    };
    assert!(branch_human_gate("/repo", &unknown, BRANCH_GATE_PHASE).is_err());
}

#[test]
fn squash_texts_replace_only_their_own_codes() {
    let codes: BTreeSet<_> = mb::gate_codes().collect();
    let squash: BTreeSet<_> = BRANCH_GATE_TEXTS_SQUASH
        .iter()
        .map(|(code, _)| *code)
        .collect();
    assert!(squash.is_subset(&codes));
    for (code, what) in BRANCH_GATE_TEXTS {
        let merged = human(code, "m", &[], "merge").what_is_required;
        let squashed = human(code, "m", &[], "squash").what_is_required;
        assert_eq!(merged, format!("{what} ({code}): m"));
        if squash.contains(code) {
            assert!(squashed.contains("Squash and merge"), "{squashed}");
        } else {
            assert_eq!(squashed, merged);
        }
        if *code == mb::GATE_PR_TITLE_INVALID {
            assert!(what.contains("Conventional Commit"));
        }
    }
}

#[test]
fn selected_commands_are_unchanged() {
    let named = |command: &&str| command.contains("milestone-binding");
    assert!(!SELECTED_COMMANDS.iter().any(named));
}

// ---------------------------------------------------------------- ContextForgeTest

fn bare_context() -> Context<'static> {
    Context::new("/repo", "/runtime")
}

#[test]
fn default_context_builds_a_gh_forge() {
    let ctx = bare_context();
    assert_eq!(ctx.forge_kind, "github");
    ctx.forge("owner/name").unwrap();
}

#[test]
fn unregistered_kind_refuses() {
    let mut ctx = bare_context();
    ctx.forge_kind = "gitlab".to_owned();
    let Err(BranchError::Refused(error)) = ctx.forge("owner/name") else {
        panic!("no refusal")
    };
    assert_eq!(error.kind, ErrorKind::ForgeKindUnregisteredError);
    let registered = error.evidence.iter().find(|(key, _)| key == "registered");
    assert_eq!(registered.unwrap().1, Value::List(vec![text("github")]));
}

#[test]
fn factory_wins_over_an_unregistered_kind() {
    let made = std::cell::RefCell::new(Vec::new());
    let mut ctx = Context::new("/repo", "/runtime");
    ctx.forge_kind = "gitlab".to_owned();
    ctx.forge_factory = Some(Box::new(|repository| {
        made.borrow_mut().push(repository.to_owned());
        Box::new(GhForge::new(repository, None))
    }));
    assert!(ctx.forge("owner/name").is_ok());
    drop(ctx);
    assert_eq!(made.into_inner(), ["owner/name"]);
}

// ---------------------------------------------------------------------- the module

#[test]
fn the_key_of_a_repository_is_the_digest_of_its_real_path() {
    let scene = Scene::new();
    let common = scene.repo().join(".git");
    let link = scene.root.join("link");
    std::os::unix::fs::symlink(&common, &link).unwrap();
    let key = mb::repo_key(&link).unwrap();
    let path = common.to_str().unwrap();
    assert_eq!(
        key,
        workflow_core::pyfmt::digest::sha256_hex(path.as_bytes())
    );
}

#[test]
fn the_clock_writes_whole_seconds_in_utc() {
    let now = mb::utc_now();
    let shape: String = now
        .chars()
        .map(|c| if c.is_ascii_digit() { '0' } else { c })
        .collect();
    assert_eq!(shape, "0000-00-00T00:00:00Z");
}

// ------------------------------------------------------- the order of what is written

const POLICY: &str = r#"{
  "schema_version": 1,
  "trunk": {"branch": "main", "remote": "origin"},
  "forge": {"kind": "github", "repository": "owner/name"},
  "milestone_branches": {"enabled": true, "branch_format": "milestone/{work_item_id}",
    "pull_request": {"draft": true, "ready_requires_green_checks": true}},
  "release": {"enabled": false, "trigger": "conventional_commit",
    "change_types": {"feat": "minor"}, "version_scheme": "semver", "tag_format": "v{version}",
    "abandoned_tags": [], "build": {"kind": "command", "argv": ["build"], "env": {}},
    "verify": {"kind": "command", "argv": ["verify", "{artifact}"]},
    "artifacts": {"paths": ["dist/pkg"], "checksums": "SHA256SUMS"},
    "publication": {"kind": "github_release", "title": "{tag}", "notes": "x"}}
}"#;

/// The state in the record, the events, and the branch at `HEAD`, seen at each look at the clock.
/// The parity cases stop a step only at a process, and no process runs between these writes.
fn seen_at_each_look(scene: &Scene, step: impl FnOnce(&Context)) -> Vec<String> {
    let key = mb::repo_key(&scene.repo().join(".git")).unwrap();
    let seen = std::cell::RefCell::new(Vec::new());
    let real = scene.real_runner();
    let mut ctx = Context::new(scene.repo(), scene.runtime());
    ctx.runner = Some(Box::new(move |argv| {
        // `git worktree list -z` needs Git 2.36.
        if argv.iter().any(|word| word == "worktree") {
            return Ok(GitOutput::ok(b""));
        }
        real(argv)
    }));
    ctx.clock = Box::new(|| {
        let record = mb::read_record(&scene.runtime(), &key, WID).unwrap();
        let state = record.map(|record| record.get("state").cloned());
        let state = match state {
            Some(Some(Value::Str(state))) => state,
            _ => "none".to_owned(),
        };
        let events = fs::read_to_string(scene.runtime().join(mb::events_rel(&key, WID)));
        let events = events.unwrap_or_default().lines().count();
        let head = fs::read_to_string(scene.repo().join(".git/HEAD")).unwrap();
        let head = head.trim_end().trim_start_matches("ref: refs/heads/");
        seen.borrow_mut()
            .push(format!("{state}, {events} events, {head}"));
        "2026-09-25T00:00:00Z".to_owned()
    });
    step(&ctx);
    drop(ctx);
    seen.into_inner()
}

#[test]
fn a_disposition_writes_its_event_before_the_record() {
    let scene = Scene::new();
    let key = mb::repo_key(&scene.repo().join(".git")).unwrap();
    let more = r#", "repository": {"remote": "origin"}, "superseded_prs": []"#;
    let rel = mb::record_rel(&key, WID);
    runtime::write_json(&scene.runtime(), rel, &record("PR_CLOSED_UNMERGED", more)).unwrap();
    let seen = seen_at_each_look(&scene, |ctx| {
        let written = mb::acknowledge(ctx, WID, mb::NEW_PR).unwrap();
        assert_eq!(written.get("state"), Some(&text(mb::BRANCH_BOUND)));
    });
    assert_eq!(
        seen,
        [
            "PR_CLOSED_UNMERGED, 0 events, main",
            "PR_CLOSED_UNMERGED, 1 events, main"
        ]
    );
}

#[test]
fn a_bind_is_recorded_before_the_branch_is_made_and_completed_after() {
    let scene = Scene::new();
    scene.write(".workflow-controller/policy.json", POLICY);
    let base = scene.commit("policy");
    scene.git(&["init", "-q", "--bare", "../origin.git"]);
    scene.git(&["remote", "add", "origin", "../origin.git"]);
    scene.write(
        mb::STATE_REL_PATH,
        &format!(
            r#"{{"work_items": {{"{WID}": {{"phase": "PLANNING", "base_commit": "{base}"}}}}}}"#
        ),
    );
    let seen = seen_at_each_look(&scene, |ctx| {
        let found = mb::preflight(ctx, None, mb::HeadPolicy::Unread).unwrap();
        assert!(matches!(found, mb::Outcome::Proceed(found) if found.action == "bound"));
    });
    assert_eq!(
        seen,
        [
            "none, 0 events, main",
            "BRANCH_PLANNED, 0 events, main",
            &format!("BRANCH_PLANNED, 1 events, {BRANCH}"),
            &format!("BRANCH_BOUND, 1 events, {BRANCH}"),
        ]
    );
}
