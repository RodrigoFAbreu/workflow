//! Tests of `forge` for what its parity cases (`c5-forge-*`) cannot show: a `gh` outside every
//! temporary directory, paths and answers that a case cannot hold, and what the module never does.
//!
//! No test starts a `gh`: each forge has a runner that answers from memory.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::forge::{
    adapter_for, vet_gh, vet_gh_among, Checks, Forge, ForgeFailure, GhForge, FORGES, PR_LIST_LIMIT,
};
use workflow_controller::gitrepo::Runner;
use workflow_controller::value::Value;
use workflow_core::git::{GitError, GitOutput, SpawnError, Timeout};
use workflow_core::pyfmt::conv::PyInt;

const REPOSITORY: &str = "owner/name";
const OID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const URL: &str = "https://github.com/owner/name/pull/7\n";

type Answer = Result<GitOutput, GitError>;

fn ok(stdout: &str) -> Answer {
    Ok(GitOutput::ok(stdout.as_bytes()))
}

fn seven() -> PyInt {
    PyInt::from_u64(7)
}

/// A pull request record with one text put in the place of another.
fn record(from: &str, to: &str) -> String {
    let record = format!(
        r#"{{"number":7,"state":"OPEN","isDraft":false,"headRefName":"head","headRefOid":"{OID}",
        "baseRefName":"main","isCrossRepository":false,"url":"u","mergedAt":null,"mergeCommit":null,
        "title":"a title","body":"a body","mergeStateStatus":"CLEAN"}}"#
    );
    assert!(record.contains(from), "{from}");
    record.replacen(from, to, 1)
}

/// The words of each call, and the answers still to give.
#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<Vec<OsString>>>,
    answers: RefCell<Vec<Answer>>,
}

impl Fake {
    fn new(answers: impl IntoIterator<Item = Answer>) -> Self {
        Fake {
            calls: RefCell::default(),
            answers: RefCell::new(answers.into_iter().collect()),
        }
    }

    fn forge(&self) -> GhForge<'_> {
        let runner: Box<Runner<'_>> = Box::new(|argv| {
            self.calls.borrow_mut().push(argv.to_vec());
            self.answers.borrow_mut().remove(0)
        });
        GhForge::new(REPOSITORY, Some(runner))
    }

    fn calls(&self) -> Vec<Vec<String>> {
        let calls = self.calls.borrow();
        let text = |argv: &Vec<OsString>| {
            let words = argv.iter().map(|word| word.to_string_lossy().into_owned());
            words.collect()
        };
        calls.iter().map(text).collect()
    }
}

fn refusal<T: std::fmt::Debug>(result: Result<T, ForgeFailure>) -> ControllerError {
    match result.unwrap_err() {
        ForgeFailure::Refused(error) => error,
        ForgeFailure::Raised(error) => panic!("not a refusal: {error:?}"),
    }
}

fn undecidable<T: std::fmt::Debug>(result: Result<T, ForgeFailure>) -> ControllerError {
    let error = refusal(result);
    assert_eq!(error.kind, ErrorKind::ForgeUndecidableError);
    assert_eq!(error.evidence[0].0, "argv");
    error
}

type Method = (&'static str, fn(&GhForge<'_>) -> Result<(), ForgeFailure>);

/// Every method that starts a `gh`, by the two words that it starts first.
const METHODS: &[Method] = &[
    ("repo view", |f| f.repository_identity().map(drop)),
    ("pr list", |f| f.list_prs("head").map(drop)),
    ("pr view", |f| f.view_pr(&seven()).map(drop)),
    ("pr create", |f| {
        f.create_draft_pr("head", "main", "t", "b").map(drop)
    }),
    ("pr ready", |f| f.mark_ready(&seven())),
    ("pr edit", |f| {
        f.edit_pr(&seven(), Some("t"), None).map(drop)
    }),
    ("pr merge", |f| f.merge_squash(&seven(), OID, "s", "b")),
    ("pr checks", |f| f.pr_checks(&seven()).map(drop)),
    ("pr list", |f| f.query_pull_requests(OID).map(drop)),
    ("run list", |f| {
        f.commit_runs(OID, "main", "main.yml").map(drop)
    }),
    ("release view", |f| f.view_release("v1").map(drop)),
    ("release create", |f| f.create_release("v1", &[], "t", "n")),
    ("release view", |f| f.upload_assets("v1", &[])),
    ("release edit", |f| f.publish_draft("v1")),
    ("release download", |f| {
        f.download_assets("v1", Path::new("out"))
    }),
];

/// `UndecidableTest.test_every_gh_failure_class_is_undecidable` and
/// `test_a_missing_gh_or_a_timeout_is_undecidable`, for every method.
#[test]
fn every_failure_of_every_method_is_undecidable() {
    let missing = GitError::Spawn(SpawnError {
        errno: SpawnError::ENOENT,
        filename_repr: "'gh'".to_owned(),
    });
    let slow = GitError::Timeout {
        cmd: vec!["gh".to_owned()],
        timeout: Timeout::Int(1),
    };
    let failures = [
        Err(missing),
        Err(slow),
        Ok(GitOutput::failed(1, b"error connecting to api.github.com")),
        Ok(GitOutput::failed(4, b"gh auth login")),
        Ok(GitOutput::failed(-9, b"")),
        Ok(GitOutput::failed(1, b"")),
    ];
    for failure in &failures {
        for (words, method) in METHODS {
            let fake = Fake::new([failure.clone()]);
            undecidable(method(&fake.forge()));
            let calls = fake.calls();
            assert_eq!(calls.len(), 1, "{words}: nothing follows a failure");
            assert_eq!(calls[0][1..3].join(" "), *words);
        }
    }
}

/// `RepositoryTest.test_the_repository_is_named_on_every_call`.
#[test]
fn every_call_names_the_repository() {
    for (words, method) in METHODS {
        let fake = Fake::new([Ok(GitOutput::failed(1, b""))]);
        method(&fake.forge()).unwrap_err();
        let argv = &fake.calls()[0];
        if *words == "repo view" {
            assert_eq!(argv[3], REPOSITORY);
            assert!(!argv.contains(&"--repo".to_owned()));
        } else {
            let at = argv.iter().position(|word| word == "--repo").unwrap();
            assert_eq!(argv[at + 1], REPOSITORY);
        }
    }
}

/// The lines of the module's code, without its comments.
fn code() -> String {
    let source = include_str!("../src/forge.rs");
    let lines = source.lines();
    let code: Vec<&str> = lines
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    code.join("\n")
}

/// The methods of the trait [`Forge`].
fn trait_methods() -> BTreeSet<String> {
    let code = code();
    let body = code.split_once("pub trait Forge {").unwrap().1;
    let body = body.split_once("\n}").unwrap().0;
    let names = body.lines().filter_map(|line| {
        let rest = line.trim_start().strip_prefix("fn ")?;
        Some(rest.split_once('(')?.0.to_owned())
    });
    names.collect()
}

/// `NoMergeOperationTest`, and over the whole module: the one merge has no way to be sent later or
/// past the rules of the branch, and nothing closes, deletes or comments.
#[test]
fn the_forge_has_one_merge_and_no_close_delete_or_comment_operation() {
    let code = code();
    let functions: Vec<&str> = code
        .lines()
        .filter_map(|line| line.split_once("fn ")?.1.split(['(', '<']).next())
        .collect();
    assert!(functions.contains(&"merge_squash"), "{functions:?}");
    for forbidden in ["close", "delete", "comment", "api"] {
        assert!(!functions.iter().any(|name| name.contains(forbidden)));
    }
    let naming = |part: &str| -> BTreeSet<&str> {
        let named = functions.iter().filter(|name| name.contains(part));
        named.copied().collect()
    };
    assert_eq!(naming("merge"), BTreeSet::from(["merge_squash"]));
    assert_eq!(naming("edit"), BTreeSet::from(["edit_pr"]));
    for word in [
        "\"api\"",
        "\"close\"",
        "\"delete\"",
        "\"comment\"",
        "--auto",
        "--disable-auto",
        "--admin",
        "--delete-branch",
        "--clobber",
    ] {
        assert!(!code.contains(word), "{word}");
    }
    assert_eq!(code.matches("\"merge\"").count(), 1);
}

/// `ForgeRegistryTest.test_registry_content_and_capabilities`,
/// `test_capabilities_cover_the_protocol_methods` and `test_adapter_for_unregistered_kind`.
#[test]
fn the_registry_holds_github_and_its_capabilities_cover_the_methods() {
    let kinds: Vec<&str> = FORGES.iter().map(|adapter| adapter.kind).collect();
    assert_eq!(kinds, ["github"]);
    let github = adapter_for("github").unwrap();
    let forge = (github.implementation)("owner/repo", None, None);
    assert_eq!(forge.repository(), "owner/repo");

    let can = github.capabilities;
    let covered: [(bool, &[&str]); 5] = [
        (
            can.pull_requests,
            &[
                "list_prs",
                "view_pr",
                "query_pull_requests",
                "repository_identity",
            ],
        ),
        (
            can.draft_pull_requests,
            &["create_draft_pr", "mark_ready", "edit_pr"],
        ),
        (can.squash_merge, &["merge_squash"]),
        (can.check_reports, &["pr_checks", "commit_runs"]),
        (
            can.releases_with_assets,
            &[
                "view_release",
                "create_release",
                "upload_assets",
                "publish_draft",
                "download_assets",
            ],
        ),
    ];
    assert!(covered.iter().all(|(declared, _)| *declared));
    let mut methods: BTreeSet<String> = covered
        .iter()
        .flat_map(|(_, names)| names.iter().map(|name| (*name).to_owned()))
        .collect();
    // An attribute in Python.
    methods.insert("repository".to_owned());
    assert_eq!(methods, trait_methods());

    let error = adapter_for("gitlab").unwrap_err();
    assert_eq!(error.kind, ErrorKind::ForgeKindUnregisteredError);
    assert!(error.kind.is_a(ErrorKind::ControllerError));
}

/// The adapter hands its runner and the checkout to vet against to the forge.
#[test]
fn an_adapter_builds_a_forge_with_the_given_runner_and_vet_root() {
    let calls = RefCell::new(0);
    let runner = |_: &[OsString]| {
        *calls.borrow_mut() += 1;
        ok("[]")
    };
    let github = adapter_for("github").unwrap();
    let plain = (github.implementation)(REPOSITORY, Some(Box::new(&runner)), None);
    assert_eq!(plain.query_pull_requests(OID).unwrap(), "[]");
    assert_eq!(*calls.borrow(), 1);
    // The vetting looks at a path that holds a NUL first, and gets no further.
    let root = Some(PathBuf::from("a\0b"));
    let vetted = (github.implementation)(REPOSITORY, Some(Box::new(&runner)), root);
    vetted.query_pull_requests(OID).unwrap_err();
    assert_eq!(*calls.borrow(), 1);
}

/// `UndecidableTest.test_a_full_page_of_prs_is_undecidable` and
/// `RunsTest.test_a_full_page_of_runs_is_undecidable`: the length is looked at before any record.
#[test]
fn a_full_page_is_undecidable() {
    let page = |count: usize| ok(&format!("[{}]", vec!["{}"; count].join(",")));
    for (count, text) in [(PR_LIST_LIMIT, "full page"), (PR_LIST_LIMIT - 1, "lacks")] {
        let fake = Fake::new([page(count), page(count)]);
        let error = undecidable(fake.forge().list_prs("b"));
        assert!(error.message.contains(text), "{}", error.message);
        let error = undecidable(fake.forge().commit_runs(OID, "main", "main.yml"));
        assert!(error.message.contains(text), "{}", error.message);
    }
}

/// `MergeTest.test_a_lost_reply_is_undecidable_but_the_merge_happened` and
/// `test_the_next_read_can_lag_the_merge`: the refusal is all that the call says, and only another
/// read shows the state.
#[test]
fn a_failed_merge_says_nothing_about_the_pull_request() {
    let merged = record("OPEN", "MERGED").replace(
        r#""mergeCommit":null"#,
        &format!(r#""mergeCommit":{{"oid":"{OID}"}}"#),
    );
    let fake = Fake::new([
        Ok(GitOutput::failed(1, b"error connecting to api.github.com")),
        ok(&record("OPEN", "OPEN")),
        ok(&merged),
    ]);
    let forge = fake.forge();
    undecidable(forge.merge_squash(&seven(), OID, "s", "b"));
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(forge.view_pr(&seven()).unwrap().state, "OPEN");
    let seen = forge.view_pr(&seven()).unwrap();
    assert_eq!(
        (seen.state.as_str(), seen.merge_commit.as_deref()),
        ("MERGED", Some(OID))
    );
}

/// Python reads a lone surrogate; this port cannot hold one (D-006), so the answer is undecidable
/// and never "no checks" or "no such release".
#[test]
fn an_answer_with_a_lone_surrogate_is_undecidable() {
    let broken = record("a title", r"\ud800");
    let fake = Fake::new([
        ok(&broken),
        ok(&format!("[{broken}]")),
        ok(URL),
        ok(&broken),
        ok(""),
        ok(&broken),
        Ok(GitOutput {
            status: 1,
            stdout: br#"[{"name":"\ud800","state":"X","bucket":"pass"}]"#.to_vec(),
            stderr: b"no checks reported".to_vec(),
        }),
        ok(r#"{"tagName":"\ud800"}"#),
    ]);
    let forge = fake.forge();
    undecidable(forge.view_pr(&seven()));
    undecidable(forge.list_prs("head"));
    undecidable(forge.create_draft_pr("head", "main", "t", "b"));
    undecidable(forge.edit_pr(&seven(), Some("t"), None));
    undecidable(forge.pr_checks(&seven()));
    undecidable(forge.view_release("v1"));
    assert_eq!(fake.calls().len(), 8);
}

/// `PullRequestTest.test_the_merge_state_is_read_and_passed_through`: each state, by both readers.
#[test]
fn every_merge_state_is_passed_through_by_both_readers() {
    for status in [
        "BLOCKED",
        "BEHIND",
        "DIRTY",
        "UNSTABLE",
        "HAS_HOOKS",
        "UNKNOWN",
        "SOMETHING_NEW",
    ] {
        let one = record("CLEAN", status);
        let fake = Fake::new([ok(&one), ok(&format!("[{one}]"))]);
        let forge = fake.forge();
        assert_eq!(forge.view_pr(&seven()).unwrap().merge_state, status);
        let listed = forge.list_prs("head").unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].merge_state, status);
    }
}

/// `PullRequestTest.test_a_malformed_pull_request_record_is_undecidable`: each wrong field, in a list.
#[test]
fn a_list_with_a_malformed_record_is_undecidable() {
    for (from, to) in [
        (r#""OPEN""#, r#""WEIRD""#),
        (OID, "not-an-oid"),
        (r#""isDraft":false"#, r#""isDraft":"yes""#),
        (
            r#""isCrossRepository":false"#,
            r#""isCrossRepository":null"#,
        ),
        (r#""mergeCommit":null"#, r#""mergeCommit":{"oid":5}"#),
        (r#""CLEAN""#, "null"),
        (r#""CLEAN""#, "3"),
    ] {
        let fake = Fake::new([
            ok(&format!("[{}]", record("a title", "a title"))),
            ok(&format!("[{}]", record(from, to))),
        ]);
        let forge = fake.forge();
        assert_eq!(forge.list_prs("head").unwrap().len(), 1);
        undecidable(forge.list_prs("head"));
        assert_eq!(fake.calls().len(), 2, "{to}");
    }
}

/// Only an empty output with the documented text is "no checks".
#[test]
fn no_checks_needs_the_documented_answer() {
    let answer = |status, stdout: &[u8], stderr: &[u8]| {
        Ok(GitOutput {
            status,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
        })
    };
    let fake = Fake::new([
        answer(1, b"", b"no checks reported on the 'x' branch"),
        answer(1, b"", b"HTTP 502"),
        answer(-1, b"", b"no checks reported"),
    ]);
    let forge = fake.forge();
    assert_eq!(forge.pr_checks(&seven()).unwrap(), Checks::NoChecks);
    undecidable(forge.pr_checks(&seven()));
    undecidable(forge.pr_checks(&seven()));
}

/// The files of a release reach `gh` as they are named, also when the name is not UTF-8.
#[test]
fn a_file_name_that_is_not_utf8_reaches_gh_unchanged() {
    let fake = Fake::new([ok(""), Ok(GitOutput::failed(1, b""))]);
    let forge = fake.forge();
    let name = Path::new(OsStr::from_bytes(b"dist//\xff.whl"));
    forge.create_release("v1", &[name], "t", "n").unwrap();
    let error = undecidable(forge.download_assets("v1", name));
    let calls = fake.calls.borrow();
    assert_eq!(calls[0][4].as_bytes(), b"dist/\xff.whl");
    assert_eq!(calls[1][5].as_bytes(), b"dist/\xff.whl");
    let Value::List(argv) = &error.evidence[0].1 else {
        panic!("argv is a list");
    };
    assert_eq!(argv[5], Value::Str("dist/\u{fffd}.whl".to_owned()));
}

/// A private directory that is removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        // Below `target`: every place that a temporary file could have is refused for `gh`.
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let path = base.join(format!("forge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Folder(path.canonicalize().unwrap())
    }

    fn mode(&self, path: &str, mode: u32) {
        fs::set_permissions(self.0.join(path), fs::Permissions::from_mode(mode)).unwrap();
    }

    fn program(&self, path: &str) -> String {
        let full = self.0.join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(&full, "#!/bin/sh\n").unwrap();
        self.mode(path, 0o755);
        full.to_str().unwrap().to_owned()
    }

    /// Whether the build directory itself lies where no `gh` may be.
    fn is_temporary(&self) -> bool {
        let tmpdir = std::env::var_os("TMPDIR").map(PathBuf::from);
        let places = ["/tmp", "/var/tmp", "/dev/shm"].map(PathBuf::from);
        places.into_iter().chain(tmpdir).any(|place| {
            let place = place.canonicalize().unwrap_or(place);
            self.0.starts_with(place)
        })
    }

    fn git(&self, folder: &Path, args: &[&str]) {
        let done = Command::new("git")
            .arg("-C")
            .arg(folder)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(args)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let error = String::from_utf8_lossy(&done.stderr);
        assert!(done.status.success(), "git {args:?}: {error}");
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The files of these tests lie in the checkout of the program, where [`vet_gh`] accepts no `gh`.
fn itself(repo: &Path) -> Vec<PathBuf> {
    vec![repo.to_owned()]
}

/// The cases run below a temporary directory, so they never get past that check of `vet_gh`.
#[test]
fn a_gh_that_everybody_can_write_is_refused() {
    let folder = Folder::new("writable");
    if folder.is_temporary() {
        eprintln!("skipped: the build directory is a temporary one");
        return;
    }
    let repo = folder.0.join("repo");
    fs::create_dir(&repo).unwrap();
    let gh = folder.program("bin/gh");
    vet_gh_among(&gh, &repo, itself).unwrap();

    let text = format!("the resolved gh '{gh}' is world-writable or in a world-writable directory");
    folder.mode("bin/gh", 0o757);
    assert_eq!(undecidable(vet_gh_among(&gh, &repo, itself)).message, text);
    folder.mode("bin/gh", 0o755);
    folder.mode("bin", 0o777);
    assert_eq!(undecidable(vet_gh_among(&gh, &repo, itself)).message, text);
    // The sticky bit does not make it safe.
    folder.mode("bin", 0o1777);
    assert_eq!(undecidable(vet_gh_among(&gh, &repo, itself)).message, text);
    folder.mode("bin", 0o755);

    // A link counts as what it leads to, in both directions.
    let link = folder.0.join("link");
    symlink(&gh, &link).unwrap();
    vet_gh_among(link.to_str().unwrap(), &repo, itself).unwrap();
    let inside = folder.program("repo/gh");
    let link = folder.0.join("bin/link");
    symlink(&inside, &link).unwrap();
    let error = undecidable(vet_gh_among(link.to_str().unwrap(), &repo, itself));
    assert_eq!(
        error.message,
        format!("the resolved gh '{inside}' is inside the repository or a worktree")
    );
}

/// A refused `gh` is never run, and a sound one is run once.
#[test]
fn the_query_vets_gh_before_it_runs_it() {
    let folder = Folder::new("query");
    if folder.is_temporary() {
        eprintln!("skipped: the build directory is a temporary one");
        return;
    }
    let repo = folder.0.join("repo");
    fs::create_dir(&repo).unwrap();
    folder.git(&repo, &["init", "-q"]);
    for (gh, runs) in [("repo/gh", 0), ("bin/gh", 1)] {
        let gh = folder.program(gh);
        let fake = Fake::new([ok("[]")]);
        let forge = fake
            .forge()
            .with_gh(&gh)
            .with_vet_root(Some(repo.clone()))
            .with_vet_folders(itself);
        assert_eq!(forge.query_pull_requests(OID).is_ok(), runs == 1);
        assert_eq!(fake.calls().len(), runs);
    }
}

/// The folders are compared as files, so a path that is no text is no way past the check.
#[test]
fn a_gh_of_a_repository_whose_path_is_not_utf8_is_refused() {
    let folder = Folder::new("bytes");
    let repo = folder.0.join(OsStr::from_bytes(b"re\xffpo"));
    fs::create_dir(&repo).unwrap();
    folder.git(&repo, &["init", "-q"]);
    let gh = folder.program("bin/gh");
    fs::copy(&gh, repo.join("gh")).unwrap();
    let link = folder.0.join("link");
    symlink(repo.join("gh"), &link).unwrap();
    let error = undecidable(vet_gh_among(link.to_str().unwrap(), &repo, itself));
    let end = "is inside the repository or a worktree";
    assert!(error.message.ends_with(end), "{}", error.message);
}

/// The folder above the repository is a checkout too. `git worktree list` does not name it.
#[test]
fn a_gh_of_a_checkout_around_the_repository_is_refused() {
    let folder = Folder::new("around");
    let repo = folder.0.join("outer/repo");
    fs::create_dir_all(&repo).unwrap();
    for place in [folder.0.join("outer"), repo.clone()] {
        folder.git(&place, &["init", "-q"]);
    }
    let gh = folder.program("outer/bin/gh");
    let text = format!("the resolved gh '{gh}' is inside the repository or a worktree");
    assert_eq!(undecidable(vet_gh(&gh, &repo)).message, text);
    let fake = Fake::new([ok("[]")]);
    let forge = fake.forge().with_gh(&gh).with_vet_root(Some(repo));
    assert!(forge.query_pull_requests(OID).is_err());
    assert_eq!(fake.calls().len(), 0);
}

/// `gh` takes no `--` before the tag of a release.
#[test]
fn a_tag_that_reads_as_an_option_never_reaches_gh() {
    let fake = Fake::new([]);
    let forge = fake.forge();
    let folder = Path::new("d");
    for tag in ["", "-v1", "--repo=x/y"] {
        for ended in [
            forge.view_release(tag).map(drop),
            forge.create_release(tag, &[], "t", "n"),
            forge.upload_assets(tag, &[]),
            forge.publish_draft(tag),
            forge.download_assets(tag, folder),
        ] {
            let error = refusal(ended);
            assert_eq!(error.kind, ErrorKind::ForgeError);
            assert_eq!(
                error.message,
                format!("'{tag}' is not a tag that gh can be given")
            );
            let evidence = vec![("tag".to_owned(), Value::Str(tag.to_owned()))];
            assert_eq!(error.evidence, evidence);
        }
    }
    assert!(fake.calls().is_empty());
}
