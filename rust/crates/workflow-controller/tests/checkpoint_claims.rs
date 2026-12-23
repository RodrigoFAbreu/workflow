//! Tests of `checkpoint_claims` for what its parity cases (`c5-claims-*`) cannot show: a real list
//! of worktrees, a file without read permission, and that the copied layout is the one of this
//! repository's own port of the Workflow.
//!
//! Every repository is a temporary one, with its own Git configuration and no network.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use workflow_controller::checkpoint_claims::{
    check, claim_path, request_projection_sha256, resolution_projection_sha256, witness_path,
    Cause, ClaimsError, CLAIMS_RELDIR, LIFECYCLE_MIN_RELEASE, RESOLUTION_TIME_KEYS,
    WITNESS_SCHEMA_VERSION, WITNESS_STATUSES,
};
use workflow_controller::gitrepo::{self, Environment};
use workflow_controller::value::{loads, Value};
use workflow_core::constants;
use workflow_core::git::{GitError, GitOutput, SystemGit, Timeout};
use workflow_core::git_transitions_5b as workflow;
use workflow_core::pure_state::amendment;
use workflow_core::temp::{SystemTempRoot, TempRoot};

const ITEM: &str = "wi-1";
const STATE: &str = "docs/ai-workflow/WORKFLOW_STATE.json";
const INSTALLATION: &str = ".workflow-manager/installation.json";
const RESOLVED: &str = r#"{"requested_at":"2026-01-01T00:00:00Z","reason":"r","resolved_at_plan_revision":2,"reconciliation_outcome":"same_content","resolved_review_content_id":"abc"}"#;
const PENDING: &str =
    r#"{"requested_at":"2026-01-01T00:00:00Z","reason":"r","resolved_at_plan_revision":null}"#;
const OTHER: &str = r#"{"reason":"other","resolved_at_plan_revision":2}"#;

/// A temporary directory with the repository `repo`, whose state holds one resolved amendment.
struct Scene {
    root: PathBuf,
}

impl Drop for Scene {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

impl Scene {
    fn new() -> Self {
        let root = SystemTempRoot.make_dir("claims-test-").unwrap();
        let scene = Self {
            root: root.canonicalize().unwrap(),
        };
        fs::create_dir(scene.repo()).unwrap();
        scene.git(&scene.repo(), &["init", "-q"]);
        scene.commit(&scene.repo(), "2.6.0", &state(&[RESOLVED]));
        scene
    }

    fn repo(&self) -> PathBuf {
        self.root.join("repo")
    }

    fn env(&self) -> Environment {
        let mut env = Environment::new();
        for (name, value) in [
            ("PATH", std::env::var_os("PATH").unwrap()),
            ("HOME", self.root.clone().into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
            ("GIT_CONFIG_GLOBAL", "/dev/null".into()),
            ("GIT_AUTHOR_NAME", "Test".into()),
            ("GIT_AUTHOR_EMAIL", "test@example.invalid".into()),
            ("GIT_COMMITTER_NAME", "Test".into()),
            ("GIT_COMMITTER_EMAIL", "test@example.invalid".into()),
        ] {
            env.insert(name.into(), value);
        }
        env
    }

    /// The real Git. One older than 2.36 has no `git worktree list -z`, so the option is taken off
    /// and the lines are ended with NUL here.
    fn runner(&self) -> impl Fn(&[OsString]) -> Result<GitOutput, GitError> {
        let git = gitrepo::subprocess_runner(Some(self.env()), Some(Timeout::Int(60)));
        move |argv| {
            if !argv.iter().any(|word| word == "worktree") {
                return git(argv);
            }
            assert_eq!(argv.last().unwrap(), "-z");
            let mut done = git(&argv[..argv.len() - 1])?;
            for byte in &mut done.stdout {
                if *byte == b'\n' {
                    *byte = 0;
                }
            }
            Ok(done)
        }
    }

    fn git(&self, folder: &Path, args: &[&str]) -> String {
        let done = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args(args)
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {args:?}: {error}");
        String::from_utf8(done.stdout).unwrap()
    }

    fn commit(&self, folder: &Path, version: &str, state: &str) {
        let version = format!(r#"{{"workflow_version": "{version}"}}"#);
        for (path, text) in [(STATE, state), (INSTALLATION, &version)] {
            fs::create_dir_all(folder.join(path).parent().unwrap()).unwrap();
            fs::write(folder.join(path), text).unwrap();
        }
        self.git(folder, &["add", "-A"]);
        self.git(folder, &["commit", "-q", "--allow-empty", "-m", "state"]);
    }

    fn linked(&self, name: &str, version: &str, state: &str) -> PathBuf {
        let path = self.root.join(name);
        let text = path.to_str().unwrap();
        self.git(&self.repo(), &["worktree", "add", "-q", "-b", name, text]);
        self.commit(&path, version, state);
        path
    }

    fn write(&self, path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn claim(&self) -> PathBuf {
        claim_path(&self.repo().join(".git"), ITEM)
    }

    fn witness(&self) -> PathBuf {
        witness_path(&self.repo().join(".git"), ITEM)
    }

    /// The cause of the refusal for the worktree `root`, `None` when nothing stands in the way.
    fn cause(&self, root: &Path) -> Option<Cause> {
        match check(root, ITEM, &self.runner()) {
            Ok(()) => None,
            Err(ClaimsError::Refused(error)) => {
                assert!(error.message.starts_with(error.cause.name()));
                assert!(error.message.ends_with(error.cause.remedy()));
                Some(error.cause)
            }
            Err(ClaimsError::Raised(error)) => panic!("not a refusal: {error:?}"),
        }
    }
}

fn state(history: &[&str]) -> String {
    let history = history.join(",");
    format!(r#"{{"work_items": {{"{ITEM}": {{"amendment_history": [{history}]}}}}}}"#)
}

fn value(text: &str) -> Value {
    loads(text).unwrap()
}

fn witness(status: &str, seq: u32) -> String {
    let projection = resolution_projection_sha256(&value(RESOLVED)).unwrap();
    format!(
        r#"{{"schema_version": 1, "work_item_id": "{ITEM}", "status": "{status}", "amendment_seq": {seq},
        "request_projection_sha256": "rrrrrrrr", "resolution_projection_sha256": "{projection}"}}"#
    )
}

/// `ClaimTest.test_a_claim_in_a_linked_worktrees_common_dir_is_the_same_claim` and
/// `test_check_writes_nothing`.
#[test]
fn a_claim_is_seen_from_every_worktree_and_nothing_is_written() {
    let scene = Scene::new();
    let linked = scene.linked("linked", "2.6.0", &state(&[RESOLVED]));
    let folder = scene.repo().join(".git").join(CLAIMS_RELDIR);
    fs::create_dir_all(&folder).unwrap();
    let status = || scene.git(&scene.repo(), &["status", "--porcelain", "--ignored"]);
    let before = status();
    for root in [&scene.repo(), &linked] {
        assert_eq!(scene.cause(root), None);
    }
    assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    assert_eq!(status(), before);

    scene.write(&scene.claim(), "{}");
    for root in [&scene.repo(), &linked] {
        assert_eq!(scene.cause(root), Some(Cause::ClaimPresent));
    }
}

/// A name, the witness, the release and the state of the linked worktree, and the decision.
type Scenario<'a> = (&'a str, Option<&'a String>, &'a str, String, Option<Cause>);

/// The scenarios of `LaggingAgreementTest.test_the_decision_matches_the_release` with their
/// expected decisions, over a real list of worktrees. The other half of that test asks a released
/// Workflow, whose files are not in this repository.
#[test]
fn a_lagging_worktree_decides_as_expected() {
    let torn = "<<<<<<< conflict".to_owned();
    let (none, resolved) = (witness("NONE", 0), witness("RESOLVED", 1));
    let lagging = Some(Cause::AmendmentLagging);
    let scenarios: [Scenario; 10] = [
        ("absent-pending", None, "2.5.1", state(&[PENDING]), lagging),
        ("absent-resolved", None, "2.5.1", state(&[RESOLVED]), None),
        (
            "none-pending",
            Some(&none),
            "2.5.1",
            state(&[PENDING]),
            lagging,
        ),
        (
            "none-resolved",
            Some(&none),
            "2.5.1",
            state(&[RESOLVED]),
            None,
        ),
        ("same", Some(&resolved), "2.5.1", state(&[RESOLVED]), None),
        (
            "conflicting",
            Some(&resolved),
            "2.5.1",
            state(&[OTHER]),
            Some(Cause::AmendmentConflict),
        ),
        (
            "pending-above",
            Some(&resolved),
            "2.5.1",
            state(&[RESOLVED, PENDING]),
            lagging,
        ),
        ("current-absent", None, "2.6.0", torn.clone(), None),
        ("current-none", Some(&none), "2.6.0", torn.clone(), None),
        ("current-resolved", Some(&resolved), "2.6.0", torn, None),
    ];
    let scene = Scene::new();
    for (name, witness, version, state, expected) in scenarios {
        if let Some(witness) = witness {
            scene.write(&scene.witness(), witness);
        }
        let linked = scene.linked(name, version, &state);
        assert_eq!(scene.cause(&scene.repo()), expected, "{name}");
        let linked = linked.to_str().unwrap();
        scene.git(&scene.repo(), &["worktree", "remove", "--force", linked]);
        let _ = fs::remove_file(scene.witness());
    }
}

/// A file that cannot be opened is unreadable, never absent.
#[test]
fn a_file_without_read_permission_is_unreadable() {
    let scene = Scene::new();
    let deny = |path: &Path| {
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        fs::read(path).is_err()
    };
    scene.write(&scene.witness(), &witness("NONE", 0));
    if !deny(&scene.witness()) {
        eprintln!("skipped: this user can read every file");
        return;
    }
    let refused = check(&scene.repo(), ITEM, &scene.runner()).unwrap_err();
    assert!(refused
        .to_string()
        .contains("cannot be read (Permission denied)"));
    assert_eq!(scene.cause(&scene.repo()), Some(Cause::AmendmentUnreadable));

    scene.write(&scene.claim(), "{}");
    assert!(deny(&scene.claim()));
    assert_eq!(scene.cause(&scene.repo()), Some(Cause::ClaimUnreadable));

    // Not even the look at the claim succeeds.
    let folder = scene.claim().parent().unwrap().to_owned();
    assert!(!folder.metadata().unwrap().permissions().readonly());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o000)).unwrap();
    let cause = scene.cause(&scene.repo());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(cause, Some(Cause::ClaimUnreadable));
}

/// Python reads a lone surrogate and this port cannot hold one (D-006): each document with one is
/// refused or counts as lagging, never as absent.
#[test]
fn a_document_with_a_lone_surrogate_never_lets_a_worker_start() {
    let scene = Scene::new();
    let broken = |text: &str| text.replacen(['r'], r"\ud800r", 1);
    scene.write(
        &scene.witness(),
        &witness("NONE", 0).replace("rrrrrrrr", r"\ud800"),
    );
    assert_eq!(scene.cause(&scene.repo()), Some(Cause::AmendmentUnreadable));

    scene.write(&scene.witness(), &witness("RESOLVED", 1));
    scene.commit(&scene.repo(), "2.6.0", &state(&[&broken(RESOLVED)]));
    assert_eq!(scene.cause(&scene.repo()), Some(Cause::AmendmentUnreadable));

    fs::remove_file(scene.witness()).unwrap();
    scene.linked("linked", r"2.6.0\ud800", &state(&[PENDING]));
    scene.commit(&scene.repo(), "2.6.0", &state(&[RESOLVED]));
    assert_eq!(scene.cause(&scene.repo()), Some(Cause::AmendmentLagging));
}

/// `PinTest`, against this repository's own port of the Workflow instead of a release's files.
#[test]
fn the_copied_layout_is_the_one_of_the_ported_workflow() {
    let sorted = |names: &[&'static str]| {
        let mut names = names.to_vec();
        names.sort_unstable();
        names
    };
    assert_eq!(CLAIMS_RELDIR, constants::CLAIMS_RELDIR);
    assert_eq!(
        WITNESS_SCHEMA_VERSION,
        constants::AMENDMENT_WITNESS_SCHEMA_VERSION
    );
    assert_eq!(
        WITNESS_STATUSES,
        sorted(constants::AMENDMENT_WITNESS_STATUSES)
    );
    assert_eq!(
        RESOLUTION_TIME_KEYS,
        sorted(constants::AMENDMENT_RESOLUTION_TIME_KEYS)
    );
    assert_eq!(LIFECYCLE_MIN_RELEASE, constants::LIFECYCLE_MIN_RELEASE);

    let scene = Scene::new();
    let (git, repo) = (SystemGit::default(), scene.repo());
    let common = repo.join(".git");
    for item in [ITEM, "../../escape", "a/b/c", "/abs/path", "ünï-çode", ""] {
        assert_eq!(
            claim_path(&common, item),
            workflow::claim_path(&git, &repo, item).unwrap()
        );
        assert_eq!(
            witness_path(&common, item),
            workflow::amendment_witness_path(&git, &repo, item).unwrap()
        );
    }
    for entry in [
        RESOLVED,
        r#"{"requested_at": "x"}"#,
        r#"{"reason": "naïve — ünï", "resolved_at_plan_revision": 1}"#,
        r#"{"b": [1, {"z": null, "a": true}], "a": "\u0001\"", "resolved_at_plan_revision": 1}"#,
    ] {
        let ours = value(entry);
        let theirs: serde_json::Value = serde_json::from_str(entry).unwrap();
        assert_eq!(
            request_projection_sha256(&ours).unwrap(),
            amendment::amendment_request_projection_sha256(&theirs).unwrap()
        );
        if theirs.get("resolved_at_plan_revision").is_some() {
            assert_eq!(
                resolution_projection_sha256(&ours).unwrap(),
                amendment::amendment_resolution_projection_sha256(&theirs).unwrap()
            );
        }
    }
}
