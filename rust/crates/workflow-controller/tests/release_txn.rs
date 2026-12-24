//! The tests of the Controller's `tests/test_release_txn.py`, with the same names. The parity
//! cases `c15a-*` compare the exact refusals, processes and states with Python.
//!
//! The remote is a bare repository in a temporary directory, and `gh` is the model below, which
//! runs inside the test: no test can reach a real one.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;

use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::forge::GhForge;
use workflow_controller::gitrepo::{self, Environment, Runner};
use workflow_controller::release_notes::{
    block_problem, digest, render_block, start_marker, trim, END_MARKER,
};
use workflow_controller::release_txn::{
    self as txn, Classification, ClassifyOptions, PublishOutcome, ReleaseContext, ReleaseError,
    ReleaseTag, ABANDONED_TAG_INCONSISTENT, ABANDONED_VERSION, ALREADY_RELEASED,
    BASELINE_UNRELEASED, COLLISION_RELEASE_WITHOUT_TAG, COLLISION_TAG_ELSEWHERE, INVALID_SUBJECT,
    INVALID_TRANSITION, NO_CHANGE, RELEASE_DUE, RELEASE_MISMATCH, RESUME, TAG_VISIBILITY_DELAYS,
};
use workflow_controller::repo_policy::{read_committed_policy, POLICY_PATH};
use workflow_core::git::{GitOutput, Timeout};
use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::temp::{SystemTempRoot, TempRoot};

const TAGGER: (&str, &str) = ("release[bot]", "bot@example.invalid");
const WID: &str = "demo-milestone";
const NOTES: &str = "The settings file arrives.\n\n- `settings show` prints it.\n\
    - Telemetry v0 records each job.";
const NOTES_TEMPLATE: &str = "pkg {tag}\n\n{release_notes}";
const SUMS: &str = "SHA256SUMS";

/// Each build has another nonce, so that two builds of a commit differ.
const TOY_BUILD: &str = r#"mkdir -p dist
printf 'pkg %s built from %s\nnonce %s\n' "$1" "$2" "$(cat /proc/sys/kernel/random/uuid)" > "dist/pkg-$1.txt"
"#;
const TOY_VERIFY: &str = r#"echo "$3" >> "$TOY_VERIFY_LOG"
[ "${1##*/}" = "pkg-$2.txt" ] && [ "$4" = "v$2" ] && [ "$(head -n 1 "$1")" = "pkg $2 built from $3" ]
"#;

type Assets = BTreeMap<String, Vec<u8>>;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Published {
    tag: String,
    is_draft: bool,
    notes: String,
    assets: Assets,
}

/// A model of `gh release`.
#[derive(Default)]
struct Gh {
    releases: Vec<Published>,
    calls: Vec<Vec<String>>,
    /// The verb that the server fails.
    failing: Option<&'static str>,
}

fn output(status: i32, stdout: impl Into<Vec<u8>>, stderr: &str) -> GitOutput {
    GitOutput {
        status,
        stdout: stdout.into(),
        stderr: stderr.as_bytes().to_vec(),
    }
}

impl Gh {
    fn run(&mut self, git: &Git, argv: &[String]) -> GitOutput {
        self.calls.push(argv.to_vec());
        let words: Vec<&str> = argv.iter().map(String::as_str).collect();
        let ["gh", "release", verb, tag, rest @ .., "--repo", "owner/name"] = &words[..] else {
            panic!("the model of gh does not know {argv:?}")
        };
        if self.failing == Some(*verb) {
            return output(1, "", "HTTP 500: Internal Server Error\n");
        }
        let found = self.releases.iter().position(|found| found.tag == *tag);
        if let ("create", [files @ .., "--verify-tag", "--title", _, "--notes", notes]) =
            (*verb, rest)
        {
            assert!(found.is_none(), "{tag} has a release");
            let known = git.run("origin.git", &["tag", "-l", tag]);
            assert_eq!(known.trim(), *tag, "a release needs its tag");
            self.releases.push(Published {
                tag: (*tag).to_owned(),
                is_draft: false,
                notes: (*notes).to_owned(),
                assets: files.iter().map(read_asset).collect(),
            });
            return output(0, "", "");
        }
        let Some(found) = found.map(|index| &mut self.releases[index]) else {
            return output(1, "", "release not found\n");
        };
        match (*verb, rest) {
            ("view", _) => {
                let assets = found.assets.iter();
                let assets = assets
                    .map(|(name, data)| format!(r#"{{"name":"{name}","size":{}}}"#, data.len()));
                let shown = format!(
                    r#"{{"tagName":"{tag}","isDraft":{},"url":"https://example.invalid/{tag}","assets":[{}]}}"#,
                    found.is_draft,
                    assets.collect::<Vec<_>>().join(",")
                );
                return output(0, shown, "");
            }
            ("download", ["--dir", folder]) => {
                for (name, data) in &found.assets {
                    fs::write(Path::new(folder).join(name), data).unwrap();
                }
            }
            ("upload", files) => {
                for (name, data) in files.iter().map(read_asset) {
                    let old = found.assets.insert(name, data);
                    assert!(old.is_none(), "an asset was replaced");
                }
            }
            ("edit", ["--draft=false"]) => found.is_draft = false,
            _ => panic!("the model of gh does not know {argv:?}"),
        }
        output(0, "", "")
    }
}

fn read_asset(file: &&str) -> (String, Vec<u8>) {
    let name = Path::new(file).file_name().unwrap().to_str().unwrap();
    (name.to_owned(), fs::read(file).unwrap())
}

/// The real Git in the scene.
#[derive(Clone)]
struct Git(PathBuf);

impl Git {
    fn env(&self) -> Environment {
        let mut env = Environment::new();
        for (name, value) in [
            ("PATH", std::env::var_os("PATH").unwrap()),
            ("HOME", self.0.clone().into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            // Variables for the name would win over the tagger of the transaction.
            ("GIT_CONFIG_GLOBAL", self.0.join("config").into_os_string()),
        ] {
            env.insert(name.into(), value);
        }
        env
    }

    fn run(&self, folder: &str, args: &[&str]) -> String {
        let done = Command::new("git")
            .args(args)
            .current_dir(self.0.join(folder))
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {args:?}: {errors}");
        String::from_utf8_lossy(&done.stdout).into_owned()
    }

    fn head(&self, folder: &str) -> String {
        self.run(folder, &["rev-parse", "HEAD"]).trim().to_owned()
    }

    fn tag(&self, tag: &str, commit: &str) {
        self.run("clone", &["tag", "-a", "-m", tag, tag, commit]);
        self.push_tag("clone", tag);
    }

    fn push_tag(&self, folder: &str, tag: &str) {
        let tag = format!("refs/tags/{tag}");
        self.run(folder, &["push", "-q", "origin", &tag]);
    }

    /// A second clone, as another run has one.
    fn other(&self) -> &'static str {
        if !self.0.join("other").exists() {
            self.run(".", &["clone", "-q", "origin.git", "other"]);
            // The same tagger could make the very same tag.
            self.run("other", &["config", "user.name", "Other"]);
        }
        self.run("other", &["fetch", "-q", "origin"]);
        "other"
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Trigger {
    Version,
    /// The same version 1.0.0 is due, from a subject.
    Conventional,
}

const BOTH: [Trigger; 2] = [Trigger::Version, Trigger::Conventional];

/// What runs just before a Git call; an answer replaces the call.
type Hook = Box<dyn Fn(&[String]) -> Option<GitOutput>>;

/// `_ReleaseCase`: a trunk with a toy adopter's policy.
struct Case {
    git: Git,
    gh: Rc<RefCell<Gh>>,
    git_calls: Rc<RefCell<Vec<Vec<String>>>>,
    abandoned: Vec<String>,
    base: String,
    trigger: Trigger,
}

impl Drop for Case {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.git.0);
        if std::thread::panicking() {
            return;
        }
        // `tearDownModule`.
        let (gh, git) = (self.gh.borrow(), self.git_calls.borrow());
        assert!(!git.is_empty(), "no call was checked");
        for word in gh.calls.iter().chain(git.iter()).flatten() {
            let forbidden = ["--clobber", "delete", "-f", "-d", "--delete"];
            assert!(
                !forbidden.contains(&word.as_str()) && !word.starts_with("--force"),
                "a forbidden argument: {word}"
            );
        }
    }
}

const CHANGE_TYPES: &str = r#""change_types": {"feat": "minor", "fix": "patch", "perf": "patch",
    "refactor": "patch", "revert": "patch", "build": "patch", "style": "patch", "docs": "none",
    "chore": "none", "ci": "none", "test": "none"}"#;

fn policy(
    trigger: Trigger,
    abandoned: &[String],
    extra: &str,
    notes: &str,
    enabled: bool,
) -> String {
    let source = match trigger {
        Trigger::Version => {
            r#""trigger": "version_change",
               "version_source": {"kind": "pyproject", "path": "pyproject.toml"}"#
        }
        Trigger::Conventional => &format!(r#""trigger": "conventional_commit", {CHANGE_TYPES}"#),
    };
    format!(
        r#"{{"schema_version": 1,
  "trunk": {{"branch": "main", "remote": "origin"}},
  "forge": {{"kind": "github", "repository": "owner/name"}},
  "milestone_branches": {{"enabled": false, "branch_format": "milestone/{{work_item_id}}",
      "pull_request": {{"draft": true, "ready_requires_green_checks": true}}}},
  "release": {{"enabled": {enabled}, {source}, {extra}
      "version_scheme": "semver", "tag_format": "v{{version}}", "abandoned_tags": {abandoned:?},
      "build": {{"kind": "command", "argv": ["sh", "build.sh", "{{version}}", "{{commit}}"]}},
      "verify": {{"kind": "command",
          "argv": ["sh", "verify.sh", "{{artifact}}", "{{version}}", "{{commit}}", "{{tag}}"]}},
      "artifacts": {{"paths": ["dist/pkg-{{version}}.txt"], "checksums": "SHA256SUMS"}},
      "publication": {{"kind": "github_release", "title": "{{tag}}", "notes": {notes:?}}}}}}}
"#
    )
}

fn overrides(entries: &[(&str, &str)]) -> String {
    let entries: Vec<String> = entries
        .iter()
        .map(|(commit, bump)| format!("{commit:?}: {bump:?}"))
        .collect();
    format!(r#""bump_overrides": {{{}}},"#, entries.join(", "))
}

fn artifact(version: &str, commit: &str, nonce: &str) -> Vec<u8> {
    format!("pkg {version} built from {commit}\nnonce {nonce}\n").into_bytes()
}

fn sums(assets: &Assets) -> Vec<u8> {
    let lines = assets
        .iter()
        .map(|(name, data)| format!("{}  {name}\n", sha256_hex(data)));
    lines.collect::<String>().into_bytes()
}

fn assets<const N: usize>(items: [(&str, Vec<u8>); N]) -> Assets {
    items.map(|(name, data)| (name.to_owned(), data)).into()
}

fn good_assets(version: &str, commit: &str) -> Assets {
    let mut good = Assets::new();
    good.insert(format!("pkg-{version}.txt"), artifact(version, commit, "0"));
    let listed = sums(&good);
    good.insert(SUMS.to_owned(), listed);
    good
}

impl Case {
    fn new() -> Self {
        let root = SystemTempRoot.make_dir("release-test-").unwrap();
        let git = Git(root.canonicalize().unwrap());
        let user = "[user]\nname = Test\nemail = test@example.invalid\n";
        fs::write(git.0.join("config"), user).unwrap();
        git.run(".", &["init", "-q", "--bare", "-b", "main", "origin.git"]);
        git.run(".", &["init", "-q", "-b", "main", "clone"]);
        git.run("clone", &["remote", "add", "origin", "../origin.git"]);
        let mut case = Case {
            git,
            gh: Rc::default(),
            git_calls: Rc::default(),
            abandoned: Vec::new(),
            base: String::new(),
            trigger: Trigger::Version,
        };
        case.write("build.sh", TOY_BUILD);
        case.write("verify.sh", TOY_VERIFY);
        case.write(".gitignore", "dist/\n");
        case.base = case.bump("1.0.0");
        case
    }

    /// The scenes of `TransactionTest` and `ConventionalTransactionTest`: version 1.0.0 is due at
    /// `base`. In the second, the tag below it is acknowledged.
    fn due(trigger: Trigger) -> Self {
        let mut case = Self::new();
        if trigger == Trigger::Conventional {
            case.git.tag("v0.9.0", &case.base);
            case.abandoned = vec!["v0.9.0".to_owned()];
            case.base = case.squash("feat!: one point oh");
            case.trigger = trigger;
        }
        case
    }

    /// The scene of `ReleaseNotesTransactionTest`.
    fn noted() -> Self {
        let case = Self::new();
        case.published("v1.0.0", &case.base);
        case
    }

    fn clone_dir(&self) -> PathBuf {
        self.git.0.join("clone")
    }

    fn path(&self, path: &str) -> PathBuf {
        self.clone_dir().join(path)
    }

    fn write(&self, path: &str, data: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }

    fn append(&self, line: &str) {
        let old = fs::read_to_string(self.path("work.txt")).unwrap_or_default();
        self.write("work.txt", format!("{old}{line}\n"));
    }

    fn switch(&self, to: &str) {
        let detach: &[&str] = if to == "main" { &[] } else { &["--detach"] };
        self.git
            .run("clone", &[&["switch", "-q"], detach, &[to]].concat());
    }

    // The history.

    fn commit_here(&self, message: &str) -> String {
        self.git.run("clone", &["add", "-A"]);
        let args = ["commit", "-q", "--allow-empty", "-m", message];
        self.git.run("clone", &args);
        self.git.head("clone")
    }

    fn commit(&self, message: &str) -> String {
        let sha = self.commit_here(message);
        self.push();
        sha
    }

    fn push(&self) {
        let args = ["push", "-q", "origin", "HEAD:refs/heads/main"];
        self.git.run("clone", &args);
    }

    fn write_version(&self, version: &str) {
        let project = format!("[project]\nname = \"pkg\"\nversion = \"{version}\"\n");
        self.write("pyproject.toml", project);
        let text = policy(Trigger::Version, &self.abandoned, "", "pkg {tag}", true);
        self.write(POLICY_PATH, text);
    }

    /// A trunk commit with `version`.
    fn bump(&self, version: &str) -> String {
        self.write_version(version);
        self.commit(&format!("version {version} {:?}", self.abandoned))
    }

    fn bump_with(&mut self, version: &str, abandoned: &[&str]) -> String {
        self.abandoned = abandoned.iter().map(|tag| (*tag).to_owned()).collect();
        self.bump(version)
    }

    fn write_conventional(&self, subject: &str, extra: &str) {
        let trigger = Trigger::Conventional;
        let text = policy(trigger, &self.abandoned, extra, "pkg {tag}", true);
        self.write(POLICY_PATH, text);
        self.append(subject);
    }

    /// A trunk commit with `subject` under the conventional policy.
    fn squash(&self, subject: &str) -> String {
        self.write_conventional(subject, "");
        self.commit(subject)
    }

    fn squash_over(&self, subject: &str, entries: &[(&str, &str)]) -> String {
        self.write_conventional(subject, &overrides(entries));
        self.commit(subject)
    }

    fn squash_with(&mut self, subject: &str, abandoned: &[&str]) -> String {
        self.abandoned = abandoned.iter().map(|tag| (*tag).to_owned()).collect();
        self.squash(subject)
    }

    /// A trunk commit that changes nothing for a release.
    fn merge(&self, name: &str) -> String {
        match self.trigger {
            Trigger::Conventional => self.squash(&format!("docs: {name}")),
            Trigger::Version => {
                self.append(name);
                self.commit(name)
            }
        }
    }

    /// A pushed branch `side`, one commit away from the trunk, where the clone returns to.
    fn side(&self, from: &str, change: impl Fn() -> String) -> String {
        self.git.run("clone", &["switch", "-q", "-c", "side", from]);
        let subject = change();
        let side = self.commit_here(&subject);
        self.git.run("clone", &["push", "-q", "origin", "side"]);
        self.switch("main");
        side
    }

    // The releases.

    fn seed(&self, tag: &str, assets: Assets, is_draft: bool) {
        self.gh.borrow_mut().releases.push(Published {
            tag: tag.to_owned(),
            is_draft,
            notes: "seeded".to_owned(),
            assets,
        });
    }

    fn drop_release(&self, tag: &str) {
        let mut gh = self.gh.borrow_mut();
        gh.releases.retain(|found| found.tag != tag);
    }

    /// `tag` at `commit` with a good published release.
    fn published(&self, tag: &str, commit: &str) {
        self.git.tag(tag, commit);
        self.seed(tag, good_assets(&tag[1..], commit), false);
    }

    fn release_of(&self, tag: &str) -> Option<Published> {
        let gh = self.gh.borrow();
        gh.releases.iter().find(|found| found.tag == tag).cloned()
    }

    fn releases(&self) -> Vec<Published> {
        self.gh.borrow().releases.clone()
    }

    /// The tags of the `gh release VERB` calls since the last context was made.
    fn gh_calls(&self, verb: &str) -> Vec<String> {
        let gh = self.gh.borrow();
        let calls = gh.calls.iter().filter(|argv| argv[2] == verb);
        calls.map(|argv| argv[3].clone()).collect()
    }

    fn sorted_views(&self) -> Vec<String> {
        let mut views = self.gh_calls("view");
        views.sort();
        views
    }

    fn remote_tags(&self) -> Vec<(String, String)> {
        let runner = gitrepo::subprocess_runner(Some(self.git.env()), None);
        gitrepo::ls_remote_tags(&self.clone_dir(), "origin", Some(&runner)).unwrap()
    }

    fn remote_tag(&self, tag: &str) -> Option<String> {
        let tags = self.remote_tags();
        let found = tags.into_iter().find(|(name, _)| name == tag);
        found.map(|(_, commit)| commit)
    }

    fn local_tags(&self) -> String {
        self.git.run("clone", &["tag", "-l"])
    }

    fn tag_message(&self, tag: &str) -> String {
        let name = format!("refs/tags/{tag}");
        let raw = self.git.run("clone", &["cat-file", "tag", &name]);
        raw.split_once("\n\n").unwrap().1.to_owned()
    }

    // The transaction.

    fn ctx(&self, commit: &str) -> ReleaseContext<'static> {
        self.hooked(commit, Box::new(|_| None))
    }

    fn hooked(&self, commit: &str, hook: Hook) -> ReleaseContext<'static> {
        let root = self.clone_dir();
        let policy = read_committed_policy(&root, commit).unwrap().unwrap();
        self.gh.borrow_mut().calls.clear();
        self.git_calls.borrow_mut().clear();
        let texts = |argv: &[OsString]| -> Vec<String> {
            argv.iter()
                .map(|word| word.to_str().unwrap().to_owned())
                .collect()
        };
        let (gh, git) = (self.gh.clone(), self.git.clone());
        let gh_runner: Box<Runner<'static>> =
            Box::new(move |argv| Ok(gh.borrow_mut().run(&git, &texts(argv))));
        let (calls, env) = (self.git_calls.clone(), self.git.env());
        let real = gitrepo::subprocess_runner(Some(env), Some(Timeout::Int(60)));
        let mut ctx = ReleaseContext::new(
            root,
            policy,
            Box::new(GhForge::new("owner/name", Some(gh_runner))),
        );
        ctx.git_runner = Some(Box::new(move |argv| {
            let shown = texts(argv);
            calls.borrow_mut().push(shown.clone());
            match hook(&shown) {
                Some(answer) => Ok(answer),
                None => real(argv),
            }
        }));
        let log = self.verify_log().to_str().unwrap().to_owned();
        ctx.command_runner = Box::new(move |argv, env, cwd| {
            let mut env = env.clone();
            env.push(("TOY_VERIFY_LOG".to_owned(), log.clone()));
            txn::run_command(argv, &env, cwd)
        });
        ctx.sleep = Box::new(|_| panic!("nothing sleeps here"));
        ctx
    }

    fn verify_log(&self) -> PathBuf {
        self.git.0.join("verify.log")
    }

    /// The commits that the verify command ran for.
    fn verify_commits(&self) -> Vec<String> {
        let log = fs::read_to_string(self.verify_log()).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    fn classify(&self, commit: &str) -> Result<Classification, ReleaseError> {
        txn::classify(&self.ctx(commit), commit, ClassifyOptions::default())
    }

    #[track_caller]
    fn state(&self, commit: &str, state: &str) -> Classification {
        let found = self.classify(commit).unwrap();
        assert_eq!(found.state, state, "{}", found.detail);
        found
    }

    #[track_caller]
    fn state_at(&self, commit: &str, state: &str, target: &str) -> Classification {
        let found = self.state(commit, state);
        assert_eq!(found.target, target);
        found
    }

    #[track_caller]
    fn assert_due(&self, commit: &str, version: &str) {
        let found = self.state_at(commit, RELEASE_DUE, commit);
        assert_eq!(found.version, version);
        assert_eq!(found.tag, format!("v{version}"));
    }

    fn build_as(&self, commit: &str, version: Option<&str>) {
        self.switch(commit);
        txn::build(&self.ctx(commit), commit, version).unwrap();
    }

    fn build(&self, commit: &str) {
        self.build_as(
            commit,
            (self.trigger == Trigger::Conventional).then_some("1.0.0"),
        );
    }

    fn publish(&self, commit: &str, built: &str) -> Result<PublishOutcome, ReleaseError> {
        self.publish_in(&self.ctx(commit), commit, built)
    }

    fn publish_in(
        &self,
        ctx: &ReleaseContext,
        commit: &str,
        built: &str,
    ) -> Result<PublishOutcome, ReleaseError> {
        txn::publish(ctx, commit, built, None, Some(TAGGER))
    }

    /// A publish whose `gh release VERB` calls the server fails.
    fn publish_failing(&self, verb: &'static str, commit: &str, built: &str) {
        self.gh.borrow_mut().failing = Some(verb);
        let error = refusal(self.publish(commit, built));
        assert_eq!(error.kind, ErrorKind::ForgeUndecidableError);
        self.gh.borrow_mut().failing = None;
    }

    #[track_caller]
    fn assert_published_at(&self, tag: &str, commit: &str) -> Published {
        assert_eq!(self.remote_tag(tag).as_deref(), Some(commit));
        let found = self.release_of(tag).unwrap();
        assert!(!found.is_draft);
        let names: Vec<&String> = found.assets.keys().collect();
        assert_eq!(names, [SUMS, &format!("pkg-{}.txt", &tag[1..])]);
        found
    }

    /// Publishing refuses with these texts, and changes no tag or release.
    #[track_caller]
    fn refused(&self, ctx: &ReleaseContext, commit: &str, built: &str, texts: &[&str]) -> String {
        let before = (self.remote_tags(), self.local_tags(), self.releases());
        let error = txn_refusal(self.publish_in(ctx, commit, built));
        for text in texts {
            assert!(error.message.contains(text), "{text}: {}", error.message);
        }
        let after = (self.remote_tags(), self.local_tags(), self.releases());
        assert_eq!(after, before);
        assert!(self.gh_calls("create").is_empty());
        error.message
    }

    // The release notes.

    /// A trunk commit whose message is stored as it is, as GitHub stores a squash commit's.
    fn land_as(&self, subject: &str, body: impl AsRef<[u8]>, notes: &str) -> String {
        self.switch("main");
        let text = policy(Trigger::Conventional, &[], "", notes, true);
        self.write(POLICY_PATH, text);
        self.append(subject);
        let mut message = subject.as_bytes().to_vec();
        if !body.as_ref().is_empty() {
            message.extend_from_slice(b"\n\n");
            message.extend_from_slice(body.as_ref());
        }
        message.push(b'\n');
        // A raw object, because `git commit` would change a message that is not UTF-8.
        self.git.run("clone", &["add", "-A"]);
        let tree = self.git.run("clone", &["write-tree"]);
        let who = "Someone <someone@example.invalid> 1700000000 +0000";
        let head = format!(
            "tree {tree}parent {}\nauthor {who}\ncommitter {who}\n\n",
            self.git.head("clone")
        );
        let file = self.git.0.join("commit");
        fs::write(&file, [head.as_bytes(), &message].concat()).unwrap();
        let file = file.to_str().unwrap();
        let args = ["hash-object", "-t", "commit", "-w", file];
        let sha = self.git.run("clone", &args);
        self.git.run("clone", &["update-ref", "HEAD", sha.trim()]);
        self.push();
        self.git.head("clone")
    }

    fn land(&self, subject: &str, body: impl AsRef<[u8]>) -> String {
        self.land_as(subject, body, NOTES_TEMPLATE)
    }

    /// A milestone's squash commit, wrapped as GitHub wraps it.
    fn milestone_of(&self, subject: &str, wid: &str, notes: &str) -> String {
        let body = github_wrap(&squash_body(wid, Some(notes)));
        let body = format!(
            "{}\n\n---------\n\nCo-authored-by: Someone <someone@example.invalid>",
            body.trim_end_matches('\n')
        );
        self.land(subject, body)
    }

    fn milestone(&self) -> String {
        self.milestone_of("feat: demo-milestone (#7)", WID, NOTES)
    }

    fn release(&self, commit: &str, built: &str, version: &str) -> PublishOutcome {
        self.build_as(built, Some(version));
        self.publish(commit, built).unwrap()
    }

    #[track_caller]
    fn included_as(&self, commit: &str, text: &str, version: &str) -> PublishOutcome {
        let (outcome, tag) = (self.release(commit, commit, version), format!("v{version}"));
        let expected = format!("pkg {tag}\n\n{text}");
        assert_eq!(self.release_of(&tag).unwrap().notes, expected);
        assert_eq!(self.tag_message(&tag), expected + "\n");
        assert!(outcome.notes.contains("included"), "{}", outcome.notes);
        outcome
    }

    #[track_caller]
    fn included(&self, commit: &str, text: &str) -> PublishOutcome {
        self.included_as(commit, text, "1.1.0")
    }

    #[track_caller]
    fn notes_refused(&self, commit: &str, texts: &[&str]) -> String {
        self.build_as(commit, Some("1.1.0"));
        self.refused(&self.ctx(commit), commit, commit, texts)
    }

    /// As [`Self::notes_refused`], for the later commit of a tag at `built`.
    #[track_caller]
    fn resume_refused(&self, commit: &str, built: &str, texts: &[&str]) -> String {
        self.build_as(built, Some("1.1.0"));
        self.refused(&self.ctx(commit), commit, built, texts)
    }
}

const SUPPLY: &str = "supply the notes in a later trunk commit";
const OPT_OUT: &str = "removes {release_notes} from release.publication.notes";

#[track_caller]
fn refusal<T>(result: Result<T, ReleaseError>) -> ControllerError {
    match result {
        Err(ReleaseError::Refused(error)) => error,
        Err(ReleaseError::Raised(error)) => panic!("raised {}", error.message()),
        Ok(_) => panic!("nothing was refused"),
    }
}

#[track_caller]
fn txn_refusal<T>(result: Result<T, ReleaseError>) -> ControllerError {
    let error = refusal(result);
    assert_eq!(error.kind, ErrorKind::ReleaseTransactionError, "{error}");
    error
}

fn contains(argv: &[String], words: &[&str]) -> bool {
    words.iter().all(|word| argv.iter().any(|arg| arg == word))
}

/// Just before this run pushes `tag`, another run pushes one at `commit`, made with `args`.
fn race(git: &Git, tag: &str, commit: &str, args: &[&str]) -> Hook {
    let (git, tag, commit) = (git.clone(), tag.to_owned(), commit.to_owned());
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    Box::new(move |argv| {
        if contains(argv, &["push", &format!("refs/tags/{tag}:refs/tags/{tag}")]) {
            let other = git.other();
            let args = args.iter().map(String::as_str);
            let args: Vec<&str> = ["tag"]
                .into_iter()
                .chain(args)
                .chain([&*tag, &*commit])
                .collect();
            git.run(other, &args);
            git.push_tag(other, &tag);
        }
        None
    })
}

/// Git fails when all `words` are among its arguments.
fn failing(words: &'static [&'static str]) -> Hook {
    Box::new(move |argv| contains(argv, words).then(|| output(128, "", "fatal: injected\n")))
}

// ---------------------------------------------------------------- ClassificationTest

#[test]
fn test_a_version_bump_is_release_due_and_no_bump_is_no_change() {
    let case = Case::new();
    let found = case.state_at(&case.base, RELEASE_DUE, &case.base);
    let outputs = [
        ("state", RELEASE_DUE),
        ("version", "1.0.0"),
        ("tag", "v1.0.0"),
        ("commit", &case.base),
    ];
    assert_eq!(found.outputs(), outputs);
    case.published("v1.0.0", &case.base);
    let later = case.merge("change");
    case.state_at(&later, NO_CHANGE, &case.base);
    assert!(case.gh_calls("download").is_empty());
    let bumped = case.bump("1.1.0");
    case.state_at(&bumped, RELEASE_DUE, &bumped);
}

#[test]
fn test_the_v1_1_0_shape_is_abandoned_version_then_no_change() {
    let mut case = Case::new();
    case.published("v1.0.0", &case.base);
    let orphan = case.bump("1.1.0");
    case.git.tag("v1.1.0", &orphan);
    let acknowledged = case.bump_with("1.1.0", &["v1.1.0"]);
    let found = case.state(&acknowledged, ABANDONED_VERSION);
    assert!(found.succeeded() && found.detail.contains("v1.1.0"));
    let patch = case.bump("1.1.1");
    case.state(&patch, RELEASE_DUE);
    case.published("v1.1.1", &patch);
    case.state(&patch, ALREADY_RELEASED);
    case.state(&case.merge("change"), NO_CHANGE);
}

fn interrupted(draft: bool) {
    let case = Case::new();
    case.published("v1.0.0", &case.base);
    let bump = case.bump("1.2.0");
    case.git.tag("v1.2.0", &bump);
    if draft {
        case.seed("v1.2.0", Assets::new(), true);
    }
    case.state_at(&case.merge("change"), RESUME, &bump);
    case.state_at(&case.merge("another"), RESUME, &bump);
}

#[test]
fn test_an_interrupted_release_whose_tag_landed_resumes_at_the_tag() {
    interrupted(false);
}

#[test]
fn test_an_interrupted_release_left_as_a_draft_resumes_at_the_tag() {
    interrupted(true);
}

#[test]
fn test_an_abandoned_tag_with_a_release_or_without_a_tag_is_inconsistent() {
    let mut case = Case::new();
    let with_release = case.bump_with("1.1.0", &["v1.1.0"]);
    case.git.tag("v1.1.0", &with_release);
    case.seed("v1.1.0", Assets::new(), true);
    case.state(&with_release, ABANDONED_TAG_INCONSISTENT);
    let untagged = case.bump_with("1.3.0", &["v1.3.0"]);
    assert!(!case
        .state(&untagged, ABANDONED_TAG_INCONSISTENT)
        .succeeded());
}

#[test]
fn test_a_later_bump_cannot_skip_an_interrupted_release() {
    let case = Case::new();
    case.published("v1.0.0", &case.base);
    case.git.tag("v1.2.0", &case.bump("1.2.0"));
    let later = case.bump("1.2.1");
    let found = case.state(&later, BASELINE_UNRELEASED);
    assert_eq!(found.unsettled, ["v1.2.0"]);
    assert!(found.detail.contains("v1.2.0"));
    case.seed("v1.2.0", Assets::new(), true);
    assert_eq!(
        case.state(&later, BASELINE_UNRELEASED).unsettled,
        ["v1.2.0"]
    );
}

#[test]
fn test_acknowledging_the_interrupted_tag_makes_the_bump_release_due() {
    let mut case = Case::new();
    case.published("v1.0.0", &case.base);
    case.git.tag("v1.2.0", &case.bump("1.2.0"));
    case.bump("1.2.1");
    let acknowledged = case.bump_with("1.2.1", &["v1.2.0"]);
    case.state_at(&acknowledged, RELEASE_DUE, &acknowledged);
}

#[test]
fn test_restoring_the_old_version_resumes_it_and_then_the_bump_is_due() {
    let mut case = Case::new();
    case.published("v1.0.0", &case.base);
    case.git.tag("v1.1.0", &case.bump("1.1.0"));
    let released = case.bump_with("1.1.1", &["v1.1.0"]);
    case.published("v1.1.1", &released);
    let bump = case.bump("1.2.0");
    case.git.tag("v1.2.0", &bump);
    case.bump("1.2.1");
    let resume = case.bump("1.2.0");
    let found = case.state_at(&resume, RESUME, &bump);
    // The acknowledged tag is never read.
    assert_eq!(case.sorted_views(), ["v1.0.0", "v1.1.1", "v1.2.0"]);
    assert!(found.unsettled.is_empty());
    case.seed("v1.2.0", good_assets("1.2.0", &bump), false);
    case.state(&case.bump("1.2.1"), RELEASE_DUE);
}

#[test]
fn test_a_hand_pushed_later_tag_cannot_skip_an_unreleased_lower_tag() {
    let mut case = Case::new();
    case.published("v1.0.0", &case.base);
    case.git.tag("v1.2.0", &case.bump("1.2.0"));
    let later = case.bump("1.2.1");
    case.git.tag("v1.2.1", &later);
    for commit in [later.clone(), case.merge("change")] {
        let found = case.state(&commit, BASELINE_UNRELEASED);
        assert_eq!(found.unsettled, ["v1.2.0"]);
    }
    let acknowledged = case.bump_with("1.2.1", &["v1.2.0"]);
    case.state_at(&acknowledged, RESUME, &later);
}

#[test]
fn test_an_acknowledged_higher_tag_does_not_settle_a_lower_one() {
    let mut case = Case::new();
    case.published("v1.0.0", &case.base);
    for version in ["1.1.5", "1.1.6", "1.2.0"] {
        case.git.tag(&format!("v{version}"), &case.bump(version));
    }
    case.bump_with("1.2.0", &["v1.2.0"]);
    let found = case.state(&case.bump("1.2.1"), BASELINE_UNRELEASED);
    assert_eq!(found.unsettled, ["v1.1.5", "v1.1.6"]);
    let views = ["v1.0.0", "v1.1.5", "v1.1.6", "v1.2.1"];
    assert_eq!(case.sorted_views(), views);
    case.bump_with("1.2.1", &["v1.2.0", "v1.1.5"]);
    let found = case.state(&case.merge("change"), BASELINE_UNRELEASED);
    assert_eq!(found.unsettled, ["v1.1.6"]);
    let settled = case.bump_with("1.2.1", &["v1.2.0", "v1.1.5", "v1.1.6"]);
    case.state(&settled, RELEASE_DUE);
    assert!(!case.gh_calls("view").contains(&"v1.1.5".to_owned()));
}

#[test]
fn test_a_lower_version_is_an_invalid_transition() {
    let case = Case::new();
    case.published("v1.2.0", &case.bump("1.2.0"));
    case.state(&case.bump("1.1.9"), INVALID_TRANSITION);
}

#[test]
fn test_a_tag_on_a_side_branch_is_a_collision() {
    let case = Case::new();
    let side = case.side("main", || {
        case.write("side.txt", "side\n");
        case.write_version("1.1.0");
        "side".to_owned()
    });
    case.git.tag("v1.1.0", &side);
    case.state(&case.bump("1.1.0"), COLLISION_TAG_ELSEWHERE);
}

#[test]
fn test_a_release_without_a_tag_is_a_collision() {
    let case = Case::new();
    case.seed("v1.0.0", good_assets("1.0.0", &case.base), false);
    case.state(&case.base, COLLISION_RELEASE_WITHOUT_TAG);
}

/// A classification of the base, and every sleep. The tag shows during the sleep `appears_at`.
fn slept(case: &Case, tag_retry: bool, appears_at: usize) -> (Classification, Vec<f64>) {
    let sleeps = Rc::new(RefCell::new(Vec::new()));
    let mut ctx = case.ctx(&case.base);
    let (git, base, seen) = (case.git.clone(), case.base.clone(), sleeps.clone());
    ctx.sleep = Box::new(move |seconds| {
        seen.borrow_mut().push(seconds);
        if seen.borrow().len() == appears_at {
            git.tag("v1.0.0", &base);
        }
    });
    let options = ClassifyOptions {
        tag_retry,
        ..ClassifyOptions::default()
    };
    let found = txn::classify(&ctx, &case.base, options).unwrap();
    let sleeps = sleeps.borrow().clone();
    (found, sleeps)
}

fn retried(appears_at: usize) -> (&'static str, Vec<f64>) {
    let case = Case::new();
    case.seed("v1.0.0", good_assets("1.0.0", &case.base), false);
    let (found, sleeps) = slept(&case, true, appears_at);
    (found.state, sleeps)
}

#[test]
fn test_a_tag_that_shows_on_the_second_read_is_not_a_collision() {
    let first = TAG_VISIBILITY_DELAYS[..1].to_vec();
    assert_eq!(retried(1), (ALREADY_RELEASED, first));
}

#[test]
fn test_a_tag_that_shows_on_the_last_read_is_not_a_collision() {
    let all = TAG_VISIBILITY_DELAYS.to_vec();
    assert_eq!(retried(all.len()), (ALREADY_RELEASED, all));
}

#[test]
fn test_a_tag_that_never_shows_is_the_collision_after_every_delay() {
    let all = TAG_VISIBILITY_DELAYS.to_vec();
    assert_eq!(retried(usize::MAX), (COLLISION_RELEASE_WITHOUT_TAG, all));
}

#[test]
fn test_a_classification_that_is_not_a_collision_never_sleeps() {
    let case = Case::new();
    case.published("v1.0.0", &case.base);
    let (found, sleeps) = slept(&case, true, usize::MAX);
    assert_eq!((found.state, sleeps), (ALREADY_RELEASED, vec![]));
}

#[test]
fn test_without_tag_retry_a_collision_never_sleeps() {
    let case = Case::new();
    case.seed("v1.0.0", good_assets("1.0.0", &case.base), false);
    let (found, sleeps) = slept(&case, false, usize::MAX);
    assert_eq!(
        (found.state, sleeps),
        (COLLISION_RELEASE_WITHOUT_TAG, vec![])
    );
}

#[test]
fn test_a_published_release_with_a_wrong_asset_is_a_mismatch() {
    let case = Case::new();
    case.git.tag("v1.0.0", &case.base);
    let good = good_assets("1.0.0", &case.base);
    let with = |name: &str, data: Vec<u8>| {
        let mut assets = good.clone();
        assets.insert(name.to_owned(), data);
        assets
    };
    let mut unverifiable = assets([("pkg-1.0.0.txt", artifact("1.0.0", &"0".repeat(40), "0"))]);
    unverifiable.insert(SUMS.to_owned(), sums(&unverifiable));
    let mut unlisted = good.clone();
    unlisted.remove(SUMS);
    let other = sums(&assets([("pkg-1.0.0.txt", b"other".to_vec())]));
    for wrong in [
        unverifiable,
        with("extra.txt", b"x".to_vec()),
        with(SUMS, other),
        unlisted,
    ] {
        case.drop_release("v1.0.0");
        case.seed("v1.0.0", wrong, false);
        assert!(!case.state(&case.base, RELEASE_MISMATCH).problems.is_empty());
    }
    case.drop_release("v1.0.0");
    case.seed("v1.0.0", good, false);
    case.state(&case.base, ALREADY_RELEASED);
    assert_eq!(case.verify_commits().last(), Some(&case.base));
}

#[test]
fn test_without_asset_verification_nothing_is_downloaded_or_run() {
    let case = Case::new();
    case.git.tag("v1.0.0", &case.base);
    case.seed("v1.0.0", assets([("extra.txt", b"x".to_vec())]), false);
    let options = ClassifyOptions {
        verify_assets: false,
        ..ClassifyOptions::default()
    };
    let found = txn::classify(&case.ctx(&case.base), &case.base, options).unwrap();
    assert_eq!((found.state, &*found.tag), (ALREADY_RELEASED, "v1.0.0"));
    assert!(found
        .detail
        .contains("assets not verified by the Controller"));
    assert!(case.gh_calls("download").is_empty());
    assert!(case.verify_commits().is_empty());
    case.state(&case.base, RELEASE_MISMATCH);
}

#[test]
fn test_the_covering_tag_is_the_lowest_at_a_strict_trunk_descendant() {
    let case = Case::new();
    let covering = |commit: &str| txn::covering_tag(&case.ctx(commit), commit).unwrap();
    assert_eq!(covering(&case.base), None);
    case.git.tag("v1.0.0", &case.base);
    let (later, latest) = (case.bump("1.1.0"), case.bump("1.2.0"));
    case.git.tag("v1.2.0", &latest);
    case.git.tag("v1.1.0", &later);
    let side = case.side(&case.base, || {
        case.write_version("1.0.5");
        "side".to_owned()
    });
    case.git.tag("v1.0.5", &side);
    let tag = |version: &str, commit: &String| {
        Some(ReleaseTag {
            name: format!("v{version}"),
            version: version.to_owned(),
            commit: commit.clone(),
        })
    };
    assert_eq!(covering(&case.base), tag("1.1.0", &later));
    assert_eq!(covering(&later), tag("1.2.0", &latest));
    assert_eq!(covering(&latest), None);
}

#[test]
fn test_a_commit_off_the_trunk_or_a_disabled_policy_refuses() {
    let case = Case::new();
    let side = case.side("main", || {
        case.write_version("1.1.0");
        "side".to_owned()
    });
    txn_refusal(case.classify(&side));
    let text = policy(Trigger::Version, &[], "", "pkg {tag}", false);
    case.write(POLICY_PATH, text);
    txn_refusal(case.classify(&case.commit("disable release")));
    case.state(&case.base, RELEASE_DUE);
}

#[test]
fn test_an_undecidable_release_read_refuses() {
    let case = Case::new();
    case.gh.borrow_mut().failing = Some("view");
    let error = refusal(case.classify(&case.base));
    assert_eq!(error.kind, ErrorKind::ForgeUndecidableError);
}

// ---------------------------------------------------------------- TransactionTest and
// ConventionalTransactionTest: each test runs under both triggers.

#[test]
fn test_release_due_tags_after_validation_and_publishes() {
    for case in BOTH.map(Case::due) {
        case.build(&case.base);
        let outcome = case.publish(&case.base, &case.base).unwrap();
        let shown = (outcome.state, outcome.action, outcome.tagged);
        assert_eq!(shown, (RELEASE_DUE, "created", true));
        let found = case.assert_published_at("v1.0.0", &case.base);
        let built = fs::read(case.path("dist/pkg-1.0.0.txt")).unwrap();
        assert_eq!(found.assets["pkg-1.0.0.txt"], built);
        let format = "--format=%(objecttype) %(taggername)";
        let tagger = case
            .git
            .run("clone", &["for-each-ref", format, "refs/tags/v1.0.0"]);
        assert_eq!(tagger.trim(), "tag release[bot]");
        case.state(&case.base, ALREADY_RELEASED);
        let again = case.publish(&case.base, &case.base).unwrap();
        assert_eq!(again.action, "already_published");
    }
}

#[test]
fn test_an_unbuilt_or_unverifiable_artifact_refuses_before_tagging() {
    for case in BOTH.map(Case::due) {
        txn_refusal(case.publish(&case.base, &case.base));
        case.build(&case.base);
        let wrong = artifact("1.0.0", &"0".repeat(40), "0");
        case.write("dist/pkg-1.0.0.txt", wrong);
        txn_refusal(case.publish(&case.base, &case.base));
        assert_eq!(case.remote_tag("v1.0.0"), None);
        assert!(!case.local_tags().contains("v1.0.0"));
    }
}

#[test]
fn test_a_build_of_another_commit_refuses() {
    for case in BOTH.map(Case::due) {
        case.build(&case.base);
        case.switch("main");
        let error = txn_refusal(case.publish(&case.merge("change"), &case.base));
        assert!(error.message.contains("targets"), "{error}");
    }
}

#[test]
fn test_interrupted_after_the_tag_push_resumes_at_the_tag() {
    for case in BOTH.map(Case::due) {
        case.build(&case.base);
        case.publish_failing("create", &case.base, &case.base);
        let object = || {
            case.git
                .run("origin.git", &["rev-parse", "refs/tags/v1.0.0"])
        };
        let pushed = object();
        case.switch("main");
        let later = case.merge("change");
        case.state_at(&later, RESUME, &case.base);
        fs::remove_file(case.verify_log()).unwrap();
        case.build(&case.base);
        let outcome = case.publish(&later, &case.base).unwrap();
        let shown = (outcome.state, outcome.action, outcome.tagged);
        assert_eq!(shown, (RESUME, "created", false));
        case.assert_published_at("v1.0.0", &case.base);
        let commits = case.verify_commits();
        assert!(!commits.is_empty() && commits.iter().all(|commit| *commit == case.base));
        // The tag was never moved or made again.
        assert_eq!(object(), pushed);
        let local = case.git.run("clone", &["rev-parse", "refs/tags/v1.0.0"]);
        assert_eq!(local, pushed);
    }
}

#[test]
fn test_a_mid_upload_draft_keeps_its_artifact() {
    for case in BOTH.map(Case::due) {
        case.git.tag("v1.0.0", &case.base);
        let present = assets([("pkg-1.0.0.txt", artifact("1.0.0", &case.base, "earlier"))]);
        case.seed("v1.0.0", present.clone(), true);
        case.build(&case.base);
        let outcome = case.publish(&case.base, &case.base).unwrap();
        assert_eq!(outcome.action, "resumed_draft");
        assert_eq!(outcome.uploaded, [SUMS]);
        let found = case.assert_published_at("v1.0.0", &case.base);
        assert_eq!(found.assets["pkg-1.0.0.txt"], present["pkg-1.0.0.txt"]);
        assert_eq!(found.assets[SUMS], sums(&present));
    }
}

#[test]
fn test_a_draft_with_only_checksums_is_filled_or_refused() {
    for case in BOTH.map(Case::due) {
        case.git.tag("v1.0.0", &case.base);
        case.build(&case.base);
        let built = fs::read(case.path("dist/pkg-1.0.0.txt")).unwrap();
        let listing = |data: Vec<u8>| assets([(SUMS, sums(&assets([("pkg-1.0.0.txt", data)])))]);
        case.seed("v1.0.0", listing(b"an earlier build".to_vec()), true);
        let before = case.releases();
        txn_refusal(case.publish(&case.base, &case.base));
        assert_eq!(case.releases(), before);

        case.drop_release("v1.0.0");
        case.seed("v1.0.0", listing(built), true);
        let outcome = case.publish(&case.base, &case.base).unwrap();
        assert_eq!(outcome.uploaded, ["pkg-1.0.0.txt"]);
        case.assert_published_at("v1.0.0", &case.base);
    }
}

#[test]
fn test_a_draft_with_a_foreign_or_unverifiable_asset_is_left_untouched() {
    for case in BOTH.map(Case::due) {
        case.git.tag("v1.0.0", &case.base);
        case.build(&case.base);
        let foreign = assets([("notes.txt", b"x".to_vec())]);
        let wrong = artifact("1.0.0", &"0".repeat(40), "0");
        for assets in [foreign, assets([("pkg-1.0.0.txt", wrong)])] {
            case.drop_release("v1.0.0");
            case.seed("v1.0.0", assets, true);
            let before = case.releases();
            txn_refusal(case.publish(&case.base, &case.base));
            assert_eq!(case.releases(), before);
            assert!(case.gh_calls("upload").is_empty() && case.gh_calls("edit").is_empty());
        }
    }
}

#[test]
fn test_a_concurrent_tag_at_the_same_commit_continues() {
    for case in BOTH.map(Case::due) {
        case.build(&case.base);
        let hook = race(&case.git, "v1.0.0", &case.base, &["-a", "-m", "other run"]);
        let ctx = case.hooked(&case.base, hook);
        let outcome = case.publish_in(&ctx, &case.base, &case.base).unwrap();
        assert_eq!((outcome.state, outcome.tagged), (RELEASE_DUE, false));
        case.assert_published_at("v1.0.0", &case.base);
    }
}

#[test]
fn test_a_concurrent_tag_at_another_commit_fails() {
    for case in BOTH.map(Case::due) {
        // Another run tags the earlier commit.
        let later = case.merge("change");
        case.build(&later);
        let hook = race(&case.git, "v1.0.0", &case.base, &["-a", "-m", "other run"]);
        txn_refusal(case.publish_in(&case.hooked(&later, hook), &later, &later));
        assert_eq!(case.remote_tag("v1.0.0").as_ref(), Some(&case.base));
        assert_eq!(case.release_of("v1.0.0"), None);
    }
}

#[test]
fn test_a_concurrent_tag_at_an_unknown_commit_fails_with_the_named_refusal() {
    for case in BOTH.map(Case::due) {
        case.build(&case.base);
        let other = case.git.other();
        let args = ["commit", "-q", "--allow-empty", "-m", "not on the trunk"];
        case.git.run(other, &args);
        let foreign = case.git.head(other);
        let hook = race(&case.git, "v1.0.0", &foreign, &["-a", "-m", "other run"]);
        let ctx = case.hooked(&case.base, hook);
        let error = txn_refusal(case.publish_in(&ctx, &case.base, &case.base));
        assert!(
            error.message.contains("pushing v1.0.0 was rejected"),
            "{error}"
        );
        assert_eq!(case.remote_tag("v1.0.0"), Some(foreign));
        assert_eq!(case.release_of("v1.0.0"), None);
    }
}

#[test]
fn test_the_build_is_of_the_classified_version() {
    let case = Case::due(Trigger::Conventional);
    let base = &*case.base;
    assert_eq!(case.classify(base).unwrap().version, "1.0.0");
    case.switch(base);
    for bad in [None, Some(""), Some("1.0")] {
        txn_refusal(txn::build(&case.ctx(base), base, bad));
    }
    // The build of another version.
    txn::build(&case.ctx(base), base, Some("1.0.1")).unwrap();
    txn_refusal(txn::verify(&case.ctx(base), base, Some("1.0.0"), None));
    txn_refusal(case.publish(base, base));
    assert_eq!(case.remote_tag("v1.0.0"), None);
}

#[test]
fn test_version_change_refuses_a_version_that_is_not_the_committed_one() {
    let case = Case::due(Trigger::Conventional);
    let legacy = case.bump("1.5.0");
    case.switch(&legacy);
    let ctx = case.ctx(&legacy);
    txn_refusal(txn::build(&ctx, &legacy, Some("1.0.0")));
    let expected = [case.path("dist/pkg-1.5.0.txt")];
    assert_eq!(txn::build(&ctx, &legacy, Some("1.5.0")).unwrap(), expected);
    assert_eq!(txn::verify(&ctx, &legacy, None, None).unwrap(), expected);
}

// ---------------------------------------------------------------- ConventionalClassificationTest

/// A legacy base that is published as `v1.0.0`.
fn based() -> Case {
    let case = Case::new();
    case.published("v1.0.0", &case.base);
    case
}

#[test]
fn test_each_type_releases_what_change_types_says() {
    for (subject, state, version) in [
        ("feat: add x", RELEASE_DUE, "1.1.0"),
        ("fix: y", RELEASE_DUE, "1.0.1"),
        ("perf(core): z", RELEASE_DUE, "1.0.1"),
        ("feat!: drop x", RELEASE_DUE, "2.0.0"),
        ("fix(api)!: rename", RELEASE_DUE, "2.0.0"),
        ("docs: a", NO_CHANGE, "1.0.0"),
        ("chore: b", NO_CHANGE, "1.0.0"),
        ("ci: c", NO_CHANGE, "1.0.0"),
        ("test: d", NO_CHANGE, "1.0.0"),
    ] {
        let case = based();
        let commit = case.squash(subject);
        let target = if state == RELEASE_DUE {
            &commit
        } else {
            &case.base
        };
        assert_eq!(case.state_at(&commit, state, target).version, version);
    }
}

#[test]
fn test_a_breaking_change_from_0_x_is_a_major() {
    let case = Case::new();
    case.published("v0.4.2", &case.base);
    case.assert_due(&case.squash("feat!: stable"), "1.0.0");
}

#[test]
fn test_the_highest_bump_in_the_range_wins() {
    let case = based();
    case.squash("docs: guide");
    let feat = case.squash("feat: thing (#12)");
    case.assert_due(&feat, "1.1.0");
    case.published("v1.1.0", &feat);
    case.squash("feat!: two");
    case.assert_due(&case.squash("fix: three"), "2.0.0");
}

#[test]
fn test_an_unclassifiable_subject_is_invalid_subject_until_an_override_settles_it() {
    for subject in [
        "Merge pull request #5 from o/feature",
        "feature: x",
        "docs!: y",
        "feat:no space",
    ] {
        let case = based();
        let bad = case.squash(subject);
        let found = case.state_at(&case.squash("fix: after"), INVALID_SUBJECT, &case.base);
        assert!(!found.succeeded() && !found.publishes());
        assert_eq!((&*found.version, &*found.tag), ("1.0.0", "v1.0.0"));
        for text in [&*bad, &format!("'{subject}'"), "bump_overrides"] {
            assert!(found.detail.contains(text), "{}", found.detail);
        }
        assert_eq!(found.problems.len(), 1);
        let settled = case.squash_over("chore: acknowledge", &[(&bad, "none")]);
        case.assert_due(&settled, "1.0.1");
    }
    assert!(txn::STATES.contains(&INVALID_SUBJECT));
    assert!(!txn::SUCCESS_STATES.contains(&INVALID_SUBJECT));
}

#[test]
fn test_every_unclassifiable_commit_is_named() {
    let case = based();
    let (first, second) = (case.squash("oops"), case.squash("more oops"));
    let problems = case
        .state(&case.squash("feat: x"), INVALID_SUBJECT)
        .problems;
    assert_eq!(problems.len(), 2);
    assert!(problems[0].starts_with(&first) && problems[1].starts_with(&second));
}

#[test]
fn test_an_override_never_replaces_a_decision() {
    let case = based();
    let legacy = case.merge("a legacy change");
    let breaking = case.squash("feat!: big");
    let docs = case.squash("docs: small");
    for (commit, bump, subject, decided) in [
        (&breaking, "none", "'feat!: big'", "major by its subject"),
        (&docs, "major", "'docs: small'", "none by its subject"),
        (&legacy, "patch", "'a legacy change'", "legacy commit"),
    ] {
        let tip = case.squash_over("chore: override", &[(commit, bump)]);
        let texts = [commit, subject, decided, "remove the entry"];
        case.refused(&case.ctx(&tip), &tip, &tip, &texts);
    }
    // One for a commit before the base tag is ignored.
    let tip = case.squash_over("chore: old override", &[(&case.base, "major")]);
    case.assert_due(&tip, "2.0.0");
}

#[test]
fn test_legacy_commits_contribute_nothing() {
    let case = based();
    fs::remove_file(case.path(POLICY_PATH)).unwrap();
    case.commit("remove the policy");
    case.state_at(&case.squash("docs: back"), NO_CHANGE, &case.base);
    case.assert_due(&case.squash("fix: x"), "1.0.1");
}

#[test]
fn test_this_repositorys_history_since_v1_3_0_releases_the_minor() {
    let case = based();
    let mut tip = String::new();
    for name in ["phase0", "roadmap", "milestone"] {
        case.git.run("clone", &["switch", "-q", "-c", name]);
        case.write(&format!("{name}.txt"), name);
        case.commit_here(&format!("work on {name}"));
        case.switch("main");
        let message = format!("Merge pull request from o/{name}");
        let args = ["merge", "-q", "--no-ff", "-m", &message, name];
        case.git.run("clone", &args);
        case.push();
        tip = case.git.head("clone");
    }
    case.state_at(&tip, NO_CHANGE, &case.base);
    let feat = case.squash("feat: squash merges and tag-derived versions (#9)");
    case.assert_due(&feat, "1.1.0");
}

fn interrupted_base(draft: bool) {
    let case = based();
    let feat = case.squash("feat: a");
    case.git.tag("v1.1.0", &feat);
    if draft {
        case.seed("v1.1.0", Assets::new(), true);
    }
    let fix = case.squash("fix: b");
    assert_eq!(case.state_at(&fix, RESUME, &feat).version, "1.1.0");
    case.drop_release("v1.1.0");
    case.seed("v1.1.0", good_assets("1.1.0", &feat), false);
    case.assert_due(&fix, "1.1.1");
}

#[test]
fn test_an_unsettled_base_is_resumed_before_the_bump_since_it() {
    interrupted_base(false);
}

#[test]
fn test_a_draft_base_is_resumed_before_the_bump_since_it() {
    interrupted_base(true);
}

#[test]
fn test_a_lower_unsettled_tag_is_baseline_unreleased_until_acknowledged() {
    let mut case = based();
    case.git.tag("v1.1.0", &case.squash("feat: a"));
    case.published("v1.2.0", &case.squash("feat: b"));
    let found = case.state(&case.squash("fix: c"), BASELINE_UNRELEASED);
    assert_eq!(found.version, "1.2.1");
    assert_eq!(found.unsettled, ["v1.1.0"]);
    let settled = case.squash_with("chore: settle", &["v1.1.0"]);
    case.assert_due(&settled, "1.2.1");
}

#[test]
fn test_an_abandoned_base_is_abandoned_version_then_the_next_bump_is_due() {
    let mut case = based();
    case.git.tag("v1.1.0", &case.squash("feat: a"));
    let docs = case.squash_with("docs: acknowledge", &["v1.1.0"]);
    assert!(case.state(&docs, ABANDONED_VERSION).succeeded());
    case.assert_due(&case.squash("fix: b"), "1.1.1");
}

#[test]
fn test_the_collision_rows() {
    let case = based();
    let side = case.side("main", || {
        case.write_conventional("feat: side", "");
        "feat: side".to_owned()
    });
    case.git.tag("v1.1.0", &side);
    case.state(&case.squash("feat: trunk"), COLLISION_TAG_ELSEWHERE);

    let case = based();
    case.seed("v1.1.0", Assets::new(), false);
    case.state(&case.squash("feat: trunk"), COLLISION_RELEASE_WITHOUT_TAG);
}

#[test]
fn test_a_rerun_at_the_release_commit_is_already_released_or_a_mismatch() {
    let case = based();
    let feat = case.squash("feat: a");
    case.git.tag("v1.1.0", &feat);
    case.seed(
        "v1.1.0",
        assets([("pkg-1.1.0.txt", b"wrong".to_vec())]),
        false,
    );
    case.state(&feat, RELEASE_MISMATCH);

    let case = based();
    let feat = case.squash("feat: a");
    case.published("v1.1.0", &feat);
    case.state_at(&feat, ALREADY_RELEASED, &feat);
    case.state_at(&case.squash("docs: b"), NO_CHANGE, &feat);
}

#[test]
fn test_without_a_base_tag_a_feat_is_0_1_0() {
    let case = Case::new();
    case.assert_due(&case.squash("feat: first"), "0.1.0");
}

#[test]
fn test_without_a_base_tag_and_without_a_bump_nothing_is_released() {
    for (legacy, history) in [
        (&[][..], &["docs: a", "chore: b"][..]),
        (&["one", "two"], &["chore: switch to conventional"]),
    ] {
        let case = Case::new();
        for name in legacy {
            case.merge(name);
        }
        let mut tip = String::new();
        for subject in history {
            tip = case.squash(subject);
        }
        let found = case.state_at(&tip, NO_CHANGE, &tip);
        assert!(found.succeeded() && !found.publishes());
        assert_eq!(found.version, "0.0.0");
        assert_eq!((found.tag_commit, found.release), (None, None));
        assert!(found.detail.contains("no release tag is reachable"));
        assert!(case.gh_calls("view").is_empty());
        case.refused(&case.ctx(&tip), &tip, &tip, &[]);
        assert!(case.remote_tags().is_empty() && case.releases().is_empty());
    }
}

#[test]
fn test_an_unparsable_historical_policy_refuses_until_overridden() {
    let case = based();
    case.write(POLICY_PATH, "{ not json");
    let broken = case.commit("feat: hand-broken policy");
    let tip = case.squash("fix: repaired");
    let texts = [&*broken, "cannot be read", "bump_overrides"];
    case.refused(&case.ctx(&tip), &tip, &tip, &texts);
    case.assert_due(
        &case.squash_over("chore: settle", &[(&broken, "major")]),
        "2.0.0",
    );
}

#[test]
fn test_an_override_never_settles_a_failed_git_read_of_a_historical_policy() {
    let case = based();
    case.write(POLICY_PATH, "{ not json");
    let broken = case.commit("feat: hand-broken policy");
    let tip = case.squash_over("chore: settle", &[(&broken, "major")]);
    case.assert_due(&tip, "2.0.0");
    // The policy is read by the real Git, so the objects themselves go away.
    let folder = Path::new(POLICY_PATH).parent().unwrap().to_str().unwrap();
    for (path, text) in [(POLICY_PATH, "cannot read"), (folder, "cannot list")] {
        let name = format!("{broken}:{path}");
        let object = case.git.run("clone", &["rev-parse", &name]);
        let (start, rest) = object.trim().split_at(2);
        let file = case.path(&format!(".git/objects/{start}/{rest}"));
        let away = case.git.0.join("away");
        fs::rename(&file, &away).unwrap();
        let texts = [&*broken, "cannot be read from Git", text];
        case.refused(&case.ctx(&tip), &tip, &tip, &texts);
        fs::rename(&away, &file).unwrap();
    }
}

// ---------------------------------------------------------------- ReleaseRangeTest

fn range(base: Option<&String>, commit: &str) -> Option<txn::ReleaseRange> {
    Some((base.cloned(), commit.to_owned()))
}

#[test]
fn test_version_change() {
    let case = Case::new();
    let base = &case.base;
    assert_eq!(
        case.state(base, RELEASE_DUE).release_range,
        range(None, base)
    );
    case.published("v1.0.0", base);
    assert_eq!(case.state(base, ALREADY_RELEASED).release_range, None);
    let merged = case.state(&case.merge("change"), NO_CHANGE);
    assert_eq!(merged.release_range, None);
    let bumped = case.bump("1.1.0");
    let found = case.state(&bumped, RELEASE_DUE);
    assert_eq!(found.release_range, range(Some(base), &bumped));
    case.git.tag("v1.1.0", &bumped);
    let later = case.state(&case.merge("later"), RESUME);
    assert_eq!(later.release_range, None);
}

#[test]
fn test_conventional_commit() {
    let case = Case::new();
    let feat = case.squash("feat: no tag yet");
    let found = case.state(&feat, RELEASE_DUE);
    assert_eq!(found.release_range, range(None, &feat));
    case.published("v0.1.0", &feat);
    let fix = case.squash("fix: since the tag");
    let docs = case.squash("docs: nothing");
    for commit in [&fix, &docs] {
        let found = case.state(commit, RELEASE_DUE);
        assert_eq!(found.release_range, range(Some(&feat), commit));
    }
    case.git.tag("v0.1.1", &fix);
    let after = case.state(&case.squash("docs: after"), RESUME);
    assert_eq!(after.release_range, None);
}

// ---------------------------------------------------------------- ReleaseNotesTransactionTest

/// GitHub's wrap of a squash commit's body: each line over 72 characters is broken at spaces, and
/// no lines are joined.
fn github_wrap(text: &str) -> String {
    let mut out: Vec<String> = Vec::new();
    for line in text.split('\n') {
        let mut current = String::new();
        for word in line.split(' ') {
            if !current.is_empty() && line.len() > 72 && current.len() + 1 + word.len() > 72 {
                out.push(std::mem::take(&mut current));
            } else if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(word);
        }
        out.push(current);
    }
    out.join("\n")
}

/// `milestone_branch.squash_body`, which is not ported yet.
fn squash_body(wid: &str, notes: Option<&str>) -> String {
    let block = notes.map(|notes| render_block(wid, notes) + "\n\n");
    format!(
        "{}Milestone `{wid}`, planned in `docs/plans/{wid}.md`, driven by workflow-controller.\n\
         Accepted at {} on `milestone/{wid}`; merge with \"Squash and merge\".\n\n\
         <!-- workflow-controller: work_item={wid} -->\n",
        block.unwrap_or_default(),
        "a".repeat(40)
    )
}

/// A block with this digest, right or wrong.
fn block_with(wid: &str, notes: &str, digest_text: &str) -> String {
    let start = start_marker(wid, notes).replace(&digest(notes), digest_text);
    format!("{start}\n{notes}\n{END_MARKER}")
}

fn block(wid: &str, notes: &str) -> String {
    block_with(wid, notes, &digest(notes))
}

#[test]
fn test_notes_from_a_wrapped_squash_commit() {
    let case = Case::noted();
    let milestone = case.milestone();
    let outcome = case.included(&milestone, NOTES);
    let expected = format!("included {WID} ({milestone})");
    assert!(outcome.notes.contains(&expected), "{}", outcome.notes);
}

#[test]
fn test_a_later_docs_commit_is_released_with_the_milestones_notes() {
    let case = Case::noted();
    case.milestone();
    case.included(&case.land("docs: release notes (#8)", "Words."), NOTES);
}

#[test]
fn test_two_milestones_in_commit_order_under_their_ids_byte_for_byte_in_the_tag() {
    let case = Case::noted();
    case.milestone_of("feat: b-item (#7)", "b-item", "B notes.");
    case.land("docs: between", "");
    let second = "A notes.\n\n### A heading\n# not a comment";
    let last = case.milestone_of("fix: a (#9)", "a-item", second);
    let text = format!("### b-item\n\nB notes.\n\n### a-item\n\n{second}");
    case.included(&last, &text);
}

#[test]
fn test_no_base_tag_includes_every_block_of_the_chain() {
    let case = Case::new();
    case.milestone_of("feat: one (#7)", "one", "One.");
    let last = case.milestone_of("feat: two (#7)", "two", "Two.");
    case.included_as(&last, "### one\n\nOne.\n\n### two\n\nTwo.", "0.1.0");
}

#[test]
fn test_missing_refuses_then_the_copied_block_publishes() {
    for body in [github_wrap(&squash_body(WID, None)), String::new()] {
        let case = Case::noted();
        let milestone = case.land("feat: demo-milestone (#7)", body);
        let texts = [
            "missing",
            "no commit of the release range carries",
            SUPPLY,
            "notes-block",
            OPT_OUT,
        ];
        let message = case.notes_refused(&milestone, &texts);
        assert!(!message.contains("rerun"));
        let docs = case.land("docs: supply the notes (#8)", render_block(WID, NOTES));
        case.included(&docs, NOTES);
    }
}

/// The part of the test that needs no `tools/release.py`: the block that the tool prints is these
/// calls' result.
#[test]
fn test_a_notes_block_tool_block_publishes_and_the_tool_refuses_bad_notes() {
    let case = Case::noted();
    case.notes_refused(&case.land("feat: no notes (#7)", ""), &["missing"]);
    let notes = trim("\nWritten by the operator.\n\n");
    assert!(matches!(block_problem(WID, &notes, None), Ok(None)));
    let docs = case.land("docs: notes", render_block(WID, &notes));
    case.included(&docs, "Written by the operator.");
}

#[test]
fn test_an_empty_block_is_damaged_until_superseded() {
    let case = Case::noted();
    let empty = case.land("feat: x (#7)", block(WID, ""));
    assert_eq!(digest(""), sha256_hex(b""));
    case.notes_refused(&empty, &["unverified", "damaged", "empty", SUPPLY]);
    case.included(&case.land("docs: notes", block(WID, "Now.")), "Now.");
}

#[test]
fn test_a_bad_digest_token_consumes_its_end_and_is_superseded() {
    let case = Case::noted();
    let bad = case.land("feat: x (#7)", block_with(WID, NOTES, &"Z".repeat(64)));
    let message = case.notes_refused(&bad, &["unverified", "sha256=", SUPPLY]);
    assert!(!message.contains("ends no block"));
    case.included(&case.land("docs: notes", block(WID, NOTES)), NOTES);
}

#[test]
fn test_a_digest_mismatch_is_superseded_and_named() {
    let case = Case::noted();
    let changed = NOTES.replace("arrives", "arrived");
    let body = github_wrap(&squash_body(WID, Some(NOTES))).replace("arrives", "arrived");
    let edited = case.land("feat: demo-milestone (#7)", body);
    let (right, found) = (digest(NOTES), digest(&changed));
    let texts = ["unverified", &*right, &*found, &*edited, WID, SUPPLY];
    case.notes_refused(&edited, &texts);
    let outcome = case.included(&case.land("docs: notes", block(WID, NOTES)), NOTES);
    let expected = format!("superseded {WID} ({edited})");
    assert!(outcome.notes.contains(&expected), "{}", outcome.notes);
}

#[test]
fn test_two_items_in_one_commit_and_two_blocks_of_one_item() {
    let case = Case::noted();
    let both = block("a-item", "A.") + "\n\n" + &block("b-item", "B.");
    let both = case.land("feat: two (#7)", both);
    case.included(&both, "### a-item\n\nA.\n\n### b-item\n\nB.");
    let twice = block(WID, "One.") + "\n\n" + &block(WID, "Two.");
    let twice = case.land("fix: twice (#8)", twice);
    case.build_as(&twice, Some("1.1.1"));
    case.refused(&case.ctx(&twice), &twice, &twice, &["more than one block"]);
    let settled = case.land("docs: notes", block(WID, "Settled."));
    case.included_as(&settled, "Settled.", "1.1.1");
}

#[test]
fn test_a_failing_commit_read_refuses_naming_the_command_and_the_rerun() {
    let case = Case::noted();
    let milestone = case.milestone();
    case.build_as(&milestone, Some("1.1.0"));
    let ctx = case.hooked(&milestone, failing(&["cat-file", "commit"]));
    let texts = [
        "unreadable",
        "cat-file commit",
        "exit 128",
        "injected",
        "rerun",
    ];
    let message = case.refused(&ctx, &milestone, &milestone, &texts);
    assert!(!message.contains(SUPPLY));
}

#[test]
fn test_malformed_markers() {
    let open = start_marker(WID, NOTES) + "\n" + NOTES;
    for (body, supersedable) in [
        (block("a/b", NOTES), false),
        (block("..", NOTES), false),
        (END_MARKER.to_owned(), false),
        (open, true),
        (block_with(WID, NOTES, "abc"), true),
    ] {
        let case = Case::noted();
        let message = case.notes_refused(&case.land("feat: x (#7)", body), &["unverified"]);
        let supplied = case.land("docs: notes", block(WID, NOTES));
        if supersedable {
            assert!(message.contains(SUPPLY), "{message}");
            case.included(&supplied, NOTES);
            continue;
        }
        for text in [
            "names no work item",
            "no supplied block can clear this",
            OPT_OUT,
        ] {
            assert!(message.contains(text), "{message}");
        }
        assert!(!message.contains(SUPPLY), "{message}");
        case.notes_refused(&supplied, &["names no work item"]);
    }
}

#[test]
fn test_anchoring_and_encodings() {
    let case = Case::noted();
    case.milestone();
    let start = start_marker(WID, NOTES);
    let quoted = format!("The block starts `{start}` and ends `{END_MARKER}`.");
    case.land("docs: describe the feature (#8)", quoted);
    let latin = case.land("docs: latin-1 (#9)", b"caf\xe9 bytes, no marker");
    let runner = gitrepo::subprocess_runner(Some(case.git.env()), None);
    let stored = gitrepo::commit_message(&case.clone_dir(), &latin, Some(&runner)).unwrap();
    assert!(stored.windows(4).any(|part| part == b"caf\xe9"));
    case.included(&case.land("docs: last", ""), NOTES);
}

#[test]
fn test_a_marker_line_in_a_non_utf8_message_refuses_naming_the_opt_out() {
    let case = Case::noted();
    let mut body = block(WID, NOTES).into_bytes();
    body.extend_from_slice(b"\n\xff");
    let texts = ["unreadable", "not valid UTF-8", OPT_OUT];
    let message = case.notes_refused(&case.land("feat: x (#7)", body), &texts);
    assert!(!message.contains(SUPPLY));
}

#[test]
fn test_opting_out_after_a_refusal_releases_the_fixed_text() {
    let case = Case::noted();
    case.notes_refused(&case.land("feat: no notes (#7)", ""), &["missing"]);
    let out = case.land_as("chore: opt out of release notes", "", "pkg {tag}");
    let outcome = case.release(&out, &out, "1.1.0");
    assert_eq!(case.release_of("v1.1.0").unwrap().notes, "pkg v1.1.0");
    assert_eq!(case.tag_message("v1.1.0"), "pkg v1.1.0\n");
    assert_eq!(outcome.notes, "");
}

#[test]
fn test_the_publish_reads_no_tree() {
    let case = Case::noted();
    case.milestone();
    let narrative = format!("docs/milestones/completed/{WID}.md");
    case.switch("main");
    case.write(&narrative, "## Release notes\n\nSomething else entirely.\n");
    let last = case.land("docs: edit the narrative after readiness", "");
    case.included(&last, NOTES);
    // Only the reads of the policy are not seen here; `c15a-notes-publish` shows them.
    for argv in case.git_calls.borrow().iter() {
        assert!(!argv.iter().any(|word| word.contains(&narrative)));
        assert!(!contains(argv, &["show"]) && !contains(argv, &["ls-tree"]));
    }
}

#[test]
fn test_a_draft_is_resumed_with_its_own_notes() {
    let case = Case::noted();
    let milestone = case.milestone();
    case.git.tag("v1.1.0", &milestone);
    case.seed("v1.1.0", Assets::new(), true);
    let outcome = case.release(&case.land("docs: later", ""), &milestone, "1.1.0");
    assert_eq!((outcome.state, outcome.action), (RESUME, "resumed_draft"));
    assert_eq!(case.release_of("v1.1.0").unwrap().notes, "seeded");
}

#[test]
fn test_a_pushed_tag_with_no_release_reuses_the_tags_message() {
    let case = Case::noted();
    let milestone = case.milestone();
    case.build_as(&milestone, Some("1.1.0"));
    case.publish_failing("create", &milestone, &milestone);
    assert_eq!(case.release_of("v1.1.0"), None);
    let expected = format!("pkg v1.1.0\n\n{NOTES}");
    assert_eq!(case.tag_message("v1.1.0"), format!("{expected}\n"));
    for later in [false, true] {
        let commit = match later {
            true => case.land("docs: after the tag", ""),
            false => milestone.clone(),
        };
        let outcome = case.release(&commit, &milestone, "1.1.0");
        assert_eq!((outcome.state, outcome.action), (RESUME, "created"));
        assert!(outcome.notes.contains("reused from tag v1.1.0"));
        assert_eq!(case.release_of("v1.1.0").unwrap().notes, expected);
        case.drop_release("v1.1.0");
    }
}

#[test]
fn test_a_tag_that_predates_the_opt_in_is_an_unverified_tag() {
    let case = Case::noted();
    case.milestone();
    let unopted = case.land_as("fix: before the opt-in (#8)", "", "pkg {tag}");
    case.build_as(&unopted, Some("1.1.0"));
    case.publish_failing("create", &unopted, &unopted);
    assert_eq!(case.tag_message("v1.1.0"), "pkg v1.1.0\n");
    let later = case.land("chore: opt in", "");
    let texts = [
        "unverified tag",
        "v1.1.0",
        "create the release for v1.1.0 by hand",
        "first difference",
    ];
    case.resume_refused(&later, &unopted, &texts);
}

#[test]
fn test_a_tag_under_another_opted_in_template_or_with_no_block_refuses() {
    let case = Case::noted();
    let milestone = case.milestone();
    let message = format!("other v1.1.0\n\n{NOTES}\n");
    let args = [
        "tag",
        "-a",
        "--cleanup=verbatim",
        "-m",
        &message,
        "v1.1.0",
        &milestone,
    ];
    case.git.run("clone", &args);
    case.git.push_tag("clone", "v1.1.0");
    let later = case.land("docs: later", "");
    case.resume_refused(&later, &milestone, &["unverified tag"]);

    let case = Case::noted();
    let bare = case.land("feat: no block (#7)", "");
    case.git.tag("v1.1.0", &bare);
    let later = case.land("docs: later", "");
    case.resume_refused(&later, &bare, &["missing", SUPPLY]);
}

#[test]
fn test_a_lightweight_tag_or_a_failing_tag_read_refuses_before_create_release() {
    let case = Case::noted();
    let milestone = case.milestone();
    case.git.run("clone", &["tag", "v1.1.0", &milestone]);
    case.git.push_tag("clone", "v1.1.0");
    let later = case.land("docs: later", "");
    case.resume_refused(&later, &milestone, &["not an annotated tag", "by hand"]);

    let case = Case::noted();
    let milestone = case.milestone();
    case.git.tag("v1.1.0", &milestone);
    let later = case.land("docs: later", "");
    case.build_as(&milestone, Some("1.1.0"));
    let ctx = case.hooked(&later, failing(&["cat-file", "tag"]));
    let texts = ["unreadable", "injected", "rerun"];
    case.refused(&ctx, &later, &milestone, &texts);
}

#[test]
fn test_a_concurrent_tag_with_the_right_notes_is_released_with_its_message() {
    let case = Case::noted();
    let milestone = case.milestone();
    let expected = format!("pkg v1.1.0\n\n{NOTES}");
    case.build_as(&milestone, Some("1.1.0"));
    let message = format!("{expected}\n");
    let args = ["-a", "--cleanup=verbatim", "-m", &message];
    let ctx = case.hooked(&milestone, race(&case.git, "v1.1.0", &milestone, &args));
    let outcome = case.publish_in(&ctx, &milestone, &milestone).unwrap();
    let shown = (outcome.state, outcome.tagged, outcome.action);
    assert_eq!(shown, (RELEASE_DUE, false, "created"));
    assert!(outcome.notes.contains("reused from tag v1.1.0"));
    assert_eq!(case.release_of("v1.1.0").unwrap().notes, expected);
}

#[test]
fn test_a_concurrent_tag_with_other_notes_or_lightweight_refuses_before_create_release() {
    let other = format!("other v1.1.0\n\n{NOTES}\n");
    for (args, text) in [
        (
            &["-a", "--cleanup=verbatim", "-m", &other][..],
            "unverified tag",
        ),
        (&[], "not an annotated tag"),
    ] {
        let case = Case::noted();
        let milestone = case.milestone();
        case.build_as(&milestone, Some("1.1.0"));
        let ctx = case.hooked(&milestone, race(&case.git, "v1.1.0", &milestone, args));
        let error = txn_refusal(case.publish_in(&ctx, &milestone, &milestone));
        for text in [text, "create the release for v1.1.0 by hand"] {
            assert!(error.message.contains(text), "{error}");
        }
        assert!(case.gh_calls("create").is_empty());
        assert_eq!(case.release_of("v1.1.0"), None);
        // This run's own tag stays local, and the read of the other wrote no ref.
        let own = format!("pkg v1.1.0\n\n{NOTES}\n");
        assert_eq!(case.tag_message("v1.1.0"), own);
    }
}

// ---------------------------------------------------------------- not in Python

/// With the real runner and a PATH that holds no `gh`, the release stops before the tag.
#[test]
fn a_missing_gh_is_never_replaced() {
    let case = Case::due(Trigger::Version);
    case.build(&case.base);
    let mut env = case.git.env();
    env.insert("PATH".into(), case.git.0.join("nothing").into_os_string());
    let runner = gitrepo::subprocess_runner(Some(env), Some(Timeout::Int(60)));
    let mut ctx = case.ctx(&case.base);
    ctx.forge = Box::new(GhForge::new("owner/name", Some(Box::new(runner))));
    let error = refusal(case.publish_in(&ctx, &case.base, &case.base));
    assert_eq!(error.kind, ErrorKind::ForgeUndecidableError);
    assert!(error.message.contains("gh could not run"), "{error}");
    assert_eq!(case.local_tags().deref(), "");
    assert_eq!(case.remote_tags(), []);
}
