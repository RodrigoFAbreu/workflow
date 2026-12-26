//! Tests of `gitrepo` for what its parity cases (`c4-*`) cannot show: what happens to the child
//! after a timeout, large output, paths that are not UTF-8, runners given by the caller, and the
//! calls that need a newer Git than the oldest one the cases run on.
//!
//! Every repository is a temporary one, with its own HOME and Git configuration and no network.

mod program;

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::gitrepo::{self, Environment, GitRepoError, HeadState};
use workflow_controller::value::Value;
use workflow_core::git::{GitError, GitOutput, SpawnError, Timeout};
use workflow_core::temp::{SystemTempRoot, TempRoot};

use program::write_program;

/// A temporary directory with a bare `origin.git` and its clone `repo`, on one commit.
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
        let root = SystemTempRoot.make_dir("gitrepo-test-").unwrap();
        let scene = Self {
            root: root.canonicalize().unwrap(),
        };
        scene.git(
            ".",
            &[
                "init",
                "-q",
                "--bare",
                "--initial-branch=main",
                "origin.git",
            ],
        );
        scene.git(".", &["init", "-q", "--initial-branch=main", "repo"]);
        scene.git("repo", &["remote", "add", "origin", "../origin.git"]);
        scene.commit("README.md", "fixture\n");
        scene.git("repo", &["push", "-q", "origin", "main"]);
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

    fn runner(&self) -> impl Fn(&[OsString]) -> Result<GitOutput, GitError> {
        gitrepo::subprocess_runner(Some(self.env()), Some(Timeout::Int(60)))
    }

    /// A Git command of the test itself; its output without the last newline.
    fn git(&self, folder: &str, args: &[&str]) -> String {
        let done = Command::new("git")
            .arg("-C")
            .arg(self.root.join(folder))
            .args(args)
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {args:?}: {error}");
        String::from_utf8(done.stdout)
            .unwrap()
            .trim_end()
            .to_owned()
    }

    fn commit(&self, name: &str, text: &str) -> String {
        fs::write(self.repo().join(name), text).unwrap();
        self.git("repo", &["add", "-A"]);
        self.git("repo", &["commit", "-q", "-m", &format!("change {name}")]);
        self.git("repo", &["rev-parse", "HEAD"])
    }

    /// The runner's environment with a `git` that is this shell script, and the script's `$HOME`.
    fn scripted(&self, script: &str) -> Environment {
        let bin = self.root.join("bin");
        fs::create_dir(&bin).unwrap();
        let git = bin.join("git");
        write_program(&git, &format!("#!/bin/sh\n{script}\n"));
        let mut path = bin.into_os_string();
        path.push(":/usr/bin:/bin");
        let mut env = self.env();
        env.insert("PATH".into(), path);
        env
    }

    fn pid(&self) -> String {
        fs::read_to_string(self.root.join("pid"))
            .unwrap()
            .trim()
            .to_owned()
    }
}

fn refusal<T: std::fmt::Debug>(result: Result<T, GitRepoError>) -> ControllerError {
    match result.unwrap_err() {
        GitRepoError::Refused(error) => {
            assert_eq!(error.kind, ErrorKind::GitOperationError);
            error
        }
        GitRepoError::Raised(error) => panic!("not a refusal: {error:?}"),
    }
}

fn answer(status: i32, stdout: &[u8]) -> Result<GitOutput, GitError> {
    Ok(GitOutput {
        status,
        stdout: stdout.to_vec(),
        stderr: Vec::new(),
    })
}

/// Whether the installed Git is at least this version; a test that needs it says when it skips.
fn git_is_at_least(scene: &Scene, wanted: (u64, u64, u64)) -> bool {
    let found = gitrepo::git_version(&scene.repo(), Some(&scene.runner())).unwrap();
    if found < wanted {
        eprintln!("skipped: Git {found:?} is older than {wanted:?}");
    }
    found >= wanted
}

// ------------------------------------------------------------------ the process

#[test]
fn a_timeout_kills_and_reaps_the_child() {
    let scene = Scene::new();
    let env = scene.scripted("echo $$ > \"$HOME/pid\"\nexec sleep 60");
    let runner = gitrepo::subprocess_runner(Some(env), Some(Timeout::Int(2)));
    let start = Instant::now();
    let error = refusal(gitrepo::tree_of(&scene.repo(), "HEAD", Some(&runner)));
    assert!(start.elapsed() < Duration::from_secs(30));
    assert!(error.message.ends_with(" timed out after 2 seconds"));
    // A child that was killed but not waited for would still have its entry, as a zombie.
    assert!(!Path::new("/proc").join(scene.pid()).exists());
}

#[test]
fn a_process_that_git_leaves_behind_with_the_pipes_open_runs_into_the_timeout() {
    let scene = Scene::new();
    let env = scene.scripted("sleep 60 &\necho $! > \"$HOME/pid\"\nexit 0");
    let runner = gitrepo::subprocess_runner(Some(env), Some(Timeout::Int(2)));
    let start = Instant::now();
    let error = refusal(gitrepo::tree_of(&scene.repo(), "HEAD", Some(&runner)));
    let elapsed = start.elapsed();
    // As in Python, only Git itself is killed.
    let left = Command::new("kill").arg(scene.pid()).status().unwrap();
    assert!(left.success());
    assert!(elapsed < Duration::from_secs(30));
    assert!(error.message.ends_with(" timed out after 2 seconds"));
}

#[test]
fn large_output_on_both_pipes_arrives_whole() {
    let scene = Scene::new();
    let env = scene.scripted(
        "head -c 3000000 /dev/zero >&2\nhead -c 3000000 /dev/zero\nhead -c 9 /dev/zero >&2",
    );
    let runner = gitrepo::subprocess_runner(Some(env), Some(Timeout::Int(60)));
    let output = runner(&["git".into()]).unwrap();
    assert_eq!(output.status, 0);
    assert_eq!(
        (output.stdout.len(), output.stderr.len()),
        (3_000_000, 3_000_009)
    );
}

#[test]
fn a_large_paragraph_reaches_git_whole() {
    let paragraph = "Key: value\n".repeat(50_000);
    assert_eq!(gitrepo::parse_trailers(&paragraph).unwrap(), paragraph);
}

#[test]
fn a_runner_that_cannot_run_git_is_a_refusal() {
    let missing = |argv: &[OsString]| {
        Err(GitError::Spawn(SpawnError {
            errno: SpawnError::ENOENT,
            filename_repr: format!("'{}'", argv[0].to_string_lossy()),
        }))
    };
    let error = refusal(gitrepo::head_state(Path::new("."), Some(&missing), false));
    assert_eq!(
        error.message,
        "git symbolic-ref could not run: [Errno 2] No such file or directory: 'git'"
    );
    let hangs = |argv: &[OsString]| {
        Err(GitError::Timeout {
            cmd: argv
                .iter()
                .map(|arg| arg.to_string_lossy().into())
                .collect(),
            timeout: Timeout::Int(1),
        })
    };
    let refs = ["refs/heads/main".to_owned()];
    let error = refusal(gitrepo::ls_remote(
        Path::new("."),
        "origin",
        &refs,
        Some(&hangs),
    ));
    assert!(error.message.starts_with("git ls-remote could not run: "));
    assert!(error.message.ends_with(" timed out after 1 seconds"));
}

#[test]
fn a_path_that_is_not_utf_8_reaches_git_unchanged() {
    let calls = RefCell::new(Vec::new());
    let spy = |argv: &[OsString]| {
        calls.borrow_mut().push(argv.to_vec());
        answer(1, b"")
    };
    let (root, work) = (OsStr::from_bytes(b"r\xff"), OsStr::from_bytes(b"w\xfe"));
    let result = gitrepo::landing_fetch(Path::new(root), Path::new(work), "main", "j1", Some(&spy));
    let error = refusal(result);
    let calls = calls.into_inner();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][2], root);
    assert!(calls[0].iter().any(|arg| arg == work));
    let Some((_, Value::List(shown))) = error.evidence.first() else {
        panic!("no argv in the evidence");
    };
    assert_eq!(shown[2], Value::Str("r\u{fffd}".into()));
}

// ------------------------------------------------------- the caller's own runner

#[test]
fn a_ref_that_moves_before_the_push_is_rejected_once_and_not_retried() {
    let scene = Scene::new();
    let real = scene.runner();
    let base = scene.git("repo", &["rev-parse", "HEAD"]);
    scene.git("repo", &["switch", "-q", "-c", "other"]);
    let theirs = scene.commit("theirs.txt", "t\n");
    scene.git("repo", &["switch", "-q", "main"]);
    scene.commit("ours.txt", "o\n");
    let pushes = RefCell::new(0);
    let racing = |argv: &[OsString]| {
        if argv[3] == "push" {
            *pushes.borrow_mut() += 1;
            // Another writer, after the check against the remote and before the push.
            scene.git("repo", &["push", "-q", "origin", "other:main"]);
        }
        real(argv)
    };
    let error = refusal(gitrepo::push_branch(
        &scene.repo(),
        "origin",
        "main",
        Some(&racing),
    ));
    assert!(error.message.starts_with("git push failed (exit 1)"));
    assert_eq!(*pushes.borrow(), 1);
    assert_ne!(theirs, base);
    assert_eq!(
        scene.git("origin.git", &["rev-parse", "refs/heads/main"]),
        theirs
    );
}

#[test]
fn a_refusal_comes_before_the_write_it_protects_from() {
    let scene = Scene::new();
    let real = scene.runner();
    scene.git("repo", &["branch", "taken"]);
    scene.git("repo", &["tag", "v1"]);
    scene.commit("b.txt", "b\n");
    fs::write(scene.repo().join("b.txt"), "edited\n").unwrap();
    let calls = RefCell::new(Vec::new());
    let spy = |argv: &[OsString]| {
        calls
            .borrow_mut()
            .push(argv[3].to_string_lossy().into_owned());
        real(argv)
    };
    let (repo, spy): (PathBuf, &gitrepo::Runner) = (scene.repo(), &spy);
    refusal(gitrepo::create_and_switch(&repo, "taken", Some(spy)));
    refusal(gitrepo::switch(&repo, "taken", Some(spy)));
    refusal(gitrepo::switch_at_head(&repo, "taken", Some(spy)));
    refusal(gitrepo::fast_forward(&repo, "taken", "main", Some(spy)));
    refusal(gitrepo::merge_trunk(&repo, "origin", "main", Some(spy)));
    refusal(gitrepo::create_annotated_tag(
        &repo,
        "v1",
        "HEAD",
        "m",
        None,
        Some(spy),
    ));
    refusal(gitrepo::push_branch(&repo, "origin", "absent", Some(spy)));
    refusal(gitrepo::push_tag(&repo, "origin", "absent", Some(spy)));
    let calls = calls.into_inner();
    for write in ["switch", "merge", "tag", "push"] {
        assert!(!calls.iter().any(|name| name == write), "{write} ran");
    }
}

#[test]
fn a_landing_with_a_bad_branch_or_job_id_runs_nothing() {
    let never = |argv: &[OsString]| panic!("ran {argv:?}");
    let (repo, never): (&Path, &gitrepo::Runner) = (Path::new("."), &never);
    for (branch, job) in [("a*", "j"), ("main", "../x"), ("main", ""), ("a:b", "j")] {
        refusal(gitrepo::landing_fetch(repo, repo, branch, job, Some(never)));
    }
    refusal(gitrepo::landing_merge(repo, "HEAD", Some(never)));
    refusal(gitrepo::landing_delete_ref(
        repo,
        "../heads/main",
        Some(never),
    ));
}

/// Python's `test_it_is_wired_into_no_lifecycle_path`: no admitted Workflow release has a
/// transition for an integration merge, so nothing but the module itself names it.
#[test]
fn merge_trunk_has_no_caller() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pending = vec![source.clone()];
    let mut callers = Vec::new();
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if fs::read_to_string(&path).unwrap().contains("merge_trunk") {
                callers.push(path.strip_prefix(&source).unwrap().to_path_buf());
            }
        }
    }
    callers.sort();
    // The second one only serves the parity cases.
    let expected = ["gitrepo.rs", "parity_ops/gitops.rs"].map(PathBuf::from);
    assert_eq!(callers, expected);
}

// ------------------------------------------------------------ with a newer Git

#[test]
fn merge_tree_of_a_clean_merge_a_conflict_and_a_failure() {
    let scene = Scene::new();
    if !git_is_at_least(&scene, (2, 38, 0)) {
        return;
    }
    let (repo, runner) = (scene.repo(), scene.runner());
    scene.git("repo", &["switch", "-q", "-c", "side"]);
    let side = scene.commit("side.txt", "side\n");
    let conflicting = scene.commit("README.md", "side\n");
    scene.git("repo", &["switch", "-q", "main"]);
    let trunk = scene.commit("README.md", "trunk\n");
    let tree = gitrepo::merge_tree(&repo, &trunk, &side, Some(&runner)).unwrap();
    let none = gitrepo::merge_tree(&repo, &trunk, &conflicting, Some(&runner)).unwrap();
    assert_eq!(none, None);
    refusal(gitrepo::merge_tree(
        &repo,
        &trunk,
        "no-such-rev",
        Some(&runner),
    ));
    let expected = HeadState {
        branch: Some("main".into()),
        commit: Some(trunk),
    };
    let head = gitrepo::head_state(&repo, Some(&runner), false).unwrap();
    assert_eq!(head, expected);
    let changes = gitrepo::tracked_changes(&repo, Some(&runner), false).unwrap();
    assert_eq!(changes, Vec::<String>::new());
    scene.git("repo", &["merge", "-q", "--no-edit", &side]);
    assert_eq!(
        tree.unwrap(),
        gitrepo::tree_of(&repo, "HEAD", Some(&runner)).unwrap()
    );
}

#[test]
fn worktree_branches_of_linked_and_detached_worktrees() {
    let scene = Scene::new();
    if !git_is_at_least(&scene, (2, 36, 0)) {
        return;
    }
    let runner = scene.runner();
    scene.git(
        "repo",
        &["worktree", "add", "-q", "-b", "milestone/a", "../one"],
    );
    scene.git("repo", &["worktree", "add", "-q", "--detach", "../two"]);
    let found = gitrepo::worktree_branches(&scene.repo(), Some(&runner)).unwrap();
    let path = |name: &str| scene.root.join(name).to_str().unwrap().to_owned();
    assert_eq!(
        found,
        [
            (path("repo"), Some("main".to_owned())),
            (path("one"), Some("milestone/a".to_owned())),
            (path("two"), None),
        ]
    );
    let linked = gitrepo::worktree_branches(&scene.root.join("one"), Some(&runner)).unwrap();
    assert_eq!(linked, found);
}

/// A worktree-scope include that only the repository's own remote URL switches on.
#[test]
fn a_conditionally_included_filter_is_named_and_does_not_run() {
    let scene = Scene::new();
    if !git_is_at_least(&scene, (2, 36, 0)) {
        return;
    }
    let (repo, runner, marker) = (scene.repo(), scene.runner(), scene.root.join("ran"));
    scene.commit("a.txt", "a\n");
    scene.commit(".gitattributes", "a.txt filter=plant\n");
    scene.git("repo", &["config", "extensions.worktreeConfig", "true"]);
    scene.git(
        "repo",
        &[
            "config",
            "remote.origin.url",
            "https://example.invalid/repo",
        ],
    );
    let include = scene.root.join("cond.cfg");
    let program = format!("touch '{}'; cat", marker.display());
    fs::write(
        &include,
        format!("[filter \"plant\"]\n\tclean = \"{program}\"\n"),
    )
    .unwrap();
    let condition = "hasconfig:remote.*.url:https://example.invalid/**";
    fs::write(
        repo.join(".git/config.worktree"),
        format!(
            "[includeIf \"{condition}\"]\n\tpath = {}\n",
            include.display()
        ),
    )
    .unwrap();
    // Another write time each time: Git has to look, and so to run the filter. The call before may have
    // refreshed the index.
    let touched = |seconds| {
        let file = fs::File::options()
            .write(true)
            .open(repo.join("a.txt"))
            .unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
            .unwrap();
    };
    touched(1_000_000_000);
    let off = gitrepo::filter_disabling_config(&repo, Some(&runner)).unwrap();
    assert_eq!(off.len(), 8);
    assert!(off.iter().any(|option| option == "filter.plant.clean="));
    let counts = gitrepo::status_counts(&repo, &off, Some(&runner)).unwrap();
    assert_eq!(counts, (0, 0));
    assert!(!marker.exists());
    touched(1_000_000_001);
    gitrepo::status_counts(&repo, &[], Some(&runner)).unwrap();
    assert!(marker.exists());
}
