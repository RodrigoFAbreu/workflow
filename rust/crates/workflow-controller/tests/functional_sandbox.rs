//! The Rust form of `tests/test_functional_sandbox.py` for the candidate, the sandbox and the walk.
//! The tests keep the Python names. Every sandbox is a real one, over real Git repositories.

mod scratch_repo;

use std::cell::Cell;
use std::fs;
use std::ops::Deref;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use scratch_repo::{git, Folder};
use workflow_controller::functional_review as fr;
use workflow_controller::functional_review::{RefusalKind, ReviewError};
use workflow_controller::runtime;
use workflow_controller::value::{loads, Value};
use workflow_core::temp::make_dir_in;
use workflow_platform::process::Interrupts;

const CHECKLIST: &str = "# Active milestone\n\n## Functional review checklist\n\n| # | Do | Expect |\n\
    | --- | --- | --- |\n| A | run the app | it prints hello |\n| B | read the data | it holds one line |\n\n## Notes\n";

/// A repository with a checklist, sources, a tracked symlink, an executable and a `.gitignore`.
/// Gives its head.
fn make_repo(dir: &Folder, name: &str, files: &[(&str, &str)]) -> String {
    let own = [
        ("docs/ACTIVE_MILESTONE.md", CHECKLIST),
        ("src/app.py", "print('hello')\n"),
        ("src/data.txt", "one\n"),
        (".gitignore", "build/\n*.pyc\n__pycache__/\n"),
        ("tool.sh", "#!/bin/sh\necho tool\n"),
    ];
    for (file, text) in own.iter().chain(files) {
        dir.write(&format!("{name}/{file}"), text);
    }
    let root = dir.path().join(name);
    set_mode(&root.join("tool.sh"), 0o755);
    symlink("src", root.join("link")).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "initial"]);
    git(&root, &["rev-parse", "HEAD"])
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn append(path: &Path, text: &str) {
    let old = fs::read_to_string(path).unwrap_or_default();
    fs::write(path, old + text).unwrap();
}

fn entries(folder: &Path) -> usize {
    fs::read_dir(folder).unwrap().count()
}

fn mkfifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

/// A repository, its candidate and a runtime root beside it. The scratch `TMPDIR`s of its sandboxes
/// are in a short folder of its own.
struct Fixture {
    dir: Folder,
    short: PathBuf,
    candidate: fr::Candidate,
    count: Cell<u32>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.short);
    }
}

/// A sandbox, with the check that the tests make of it.
struct Built(fr::Sandbox);

impl Deref for Built {
    type Target = fr::Sandbox;

    fn deref(&self) -> &fr::Sandbox {
        &self.0
    }
}

impl Built {
    fn check(&self) -> Vec<String> {
        self.check_bound(&Interrupts::never()).unwrap()
    }

    fn at(&self, name: &str) -> PathBuf {
        self.clone_dir().join(name)
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = Folder::new();
        let head = make_repo(&dir, "repo", &[]);
        fs::create_dir(dir.path().join("rt")).unwrap();
        let candidate = capture(&dir.path().join("repo"), &head);
        Fixture {
            short: make_dir_in(Path::new("/tmp"), "wfa-").unwrap(),
            candidate,
            count: Cell::new(0),
            dir,
        }
    }

    fn runtime(&self) -> PathBuf {
        self.dir.path().join("rt")
    }

    fn area(&self) -> PathBuf {
        self.runtime().join(fr::SANDBOX_AREA)
    }

    fn build_at(
        &self,
        runtime_root: &Path,
        candidate: &fr::Candidate,
        tmp_roots: &[PathBuf],
    ) -> fr::Result<Built> {
        self.count.set(self.count.get() + 1);
        let plan = fr::SandboxPlan {
            runtime_root,
            job_id: &format!("b{}", self.count.get()),
            work_item_id: "item-1",
            operator_home: &self.dir.path().join("operator"),
            account_file: &self.dir.path().join("operator-home/.claude.json"),
            interpreter: fr::Interpreter {
                python: "/usr/bin/python3".as_ref(),
                package_parent: Path::new("/opt/pkg"),
            },
            tmp_roots,
        };
        fr::build_sandbox(candidate, &plan, &Interrupts::never()).map(Built)
    }

    fn try_build(&self, candidate: &fr::Candidate) -> fr::Result<Built> {
        self.build_at(
            &self.runtime(),
            candidate,
            std::slice::from_ref(&self.short),
        )
    }

    fn build(&self) -> Built {
        self.try_build(&self.candidate).unwrap()
    }

    /// A build that ends as unavailable and leaves nothing.
    fn unavailable(&self, answer: fr::Result<Built>, cause: &str) -> String {
        let Err(ReviewError::Refused(refusal)) = answer else {
            panic!("{:?}", answer.map(|built| built.0));
        };
        assert_eq!(refusal.kind, RefusalKind::TesterUnavailable);
        let is_cause = |(key, value): &(String, Value)| {
            *key == "cause" && matches!(value, Value::Str(text) if text == cause)
        };
        assert!(refusal.evidence.iter().any(is_cause), "{refusal:?}");
        assert_eq!(entries(&self.area()), 0);
        assert_eq!(entries(&self.short), 0);
        refusal.message
    }
}

fn capture(repo: &Path, head: &str) -> fr::Candidate {
    fr::capture_candidate(repo, head, Some("main"), &Interrupts::never()).unwrap()
}

mod candidate_test {
    use super::*;

    #[test]
    fn test_the_manifest_holds_every_tracked_path_with_its_mode_size_and_digest() {
        let fixture = Fixture::new();
        let manifest = &fixture.candidate.manifest;
        let names: Vec<&str> = manifest.keys().map(|name| name.to_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                ".gitignore",
                "docs/ACTIVE_MILESTONE.md",
                "link",
                "src/app.py",
                "src/data.txt",
                "tool.sh"
            ]
        );
        let entry = |name: &str| &manifest[std::ffi::OsStr::new(name)];
        assert_eq!(entry("tool.sh").mode, "100755");
        assert_eq!(entry("link").target.as_deref().unwrap(), "src");
        let app = b"print('hello')\n";
        assert_eq!(entry("src/app.py").size, app.len() as u64);
        assert_eq!(entry("src/app.py").digest, fr::sha256_bytes(app));
    }

    #[test]
    fn test_the_checklist_blob_is_the_real_repositorys() {
        let fixture = Fixture::new();
        let candidate = &fixture.candidate;
        let name = format!("{}:docs/ACTIVE_MILESTONE.md", candidate.head);
        let blob = git(&candidate.repo_root, &["rev-parse", &name]);
        assert_eq!(candidate.checklist_blob, blob);
    }

    #[test]
    fn test_the_flows_are_numbered_from_the_real_blob() {
        let fixture = Fixture::new();
        let flows = fr::candidate_flows(&fixture.candidate, &Interrupts::never()).unwrap();
        let flows: Vec<_> = flows.iter().map(|f| (&*f.flow_id, &*f.label)).collect();
        assert_eq!(flows, [("flow-1", "A"), ("flow-2", "B")]);
    }

    #[test]
    fn test_a_submodule_is_not_supported() {
        let fixture = Fixture::new();
        make_repo(&fixture.dir, "sub", &[]);
        let repo = &fixture.candidate.repo_root;
        let sub = fixture.dir.path().join("sub");
        let allow = ["-c", "protocol.file.allow=always"];
        let add = ["submodule", "add", "-q", sub.to_str().unwrap(), "vendor"];
        git(repo, &[&allow[..], &add[..]].concat());
        git(repo, &["commit", "-q", "-m", "submodule"]);
        let answer = fr::capture_candidate(repo, "HEAD", None, &Interrupts::never());
        let Err(ReviewError::Refused(refusal)) = answer else {
            panic!("{answer:?}");
        };
        assert_eq!(refusal.kind, RefusalKind::TesterUnavailable);
        assert!(refusal.message.contains("submodule"));
    }
}

mod sandbox_build_test {
    use super::*;

    fn object_files(folder: &Path, found: &mut Vec<u64>) {
        for entry in fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                object_files(&path, found);
            } else {
                found.push(path.metadata().unwrap().ino());
            }
        }
    }

    #[test]
    fn test_the_clone_shares_no_object_file_with_the_real_repository() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let (mut real, mut mine) = (Vec::new(), Vec::new());
        let objects = fixture.candidate.repo_root.join(".git/objects");
        object_files(&objects, &mut real);
        object_files(&built.at(".git/objects"), &mut mine);
        assert!(!mine.is_empty() && mine.iter().all(|inode| !real.contains(inode)));
    }

    #[test]
    fn test_origin_is_a_scratch_bare_repository_holding_the_branch() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let (clone, head) = (built.clone_dir(), &fixture.candidate.head);
        let origin = built.origin();
        let url = git(&clone, &["remote", "get-url", "origin"]);
        assert_eq!(Path::new(&url), origin);
        assert_eq!(git(&origin, &["rev-parse", "main"]), *head);
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), *head);
        assert_eq!(git(&clone, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    }

    #[test]
    fn test_a_fresh_clone_is_bound_and_the_writable_locations_exist_empty() {
        let fixture = Fixture::new();
        let built = fixture.build();
        assert_eq!(built.writable, ["build", "__pycache__"]);
        assert!(built.at("__pycache__").is_symlink());
        assert_eq!(entries(&built.at("__pycache__")), 0);
        let refused: Vec<&str> = built.refused.iter().map(|r| &*r.pattern).collect();
        assert_eq!(refused, ["*.pyc"]);
        assert_eq!(built.check(), [""; 0]);
    }

    #[test]
    fn test_the_writable_locations_are_external_folders_reached_by_links() {
        let fixture = Fixture::new();
        let built = fixture.build();
        for name in &built.writable {
            let external = built.base.join("writable").join(name);
            assert!(external.is_dir() && !external.is_symlink());
            assert_eq!(fs::read_link(built.at(name)).unwrap(), external);
            assert_eq!(built.writable_links()[name], external);
        }
        let settings = built.settings().unwrap();
        let filesystem = settings.get("sandbox").and_then(|s| s.get("filesystem"));
        let Some(Value::List(allowed)) = filesystem.and_then(|f| f.get("allowWrite")) else {
            panic!("{settings:?}");
        };
        let allowed: Vec<&Path> = allowed
            .iter()
            .map(|path| match path {
                Value::Str(path) => Path::new(path),
                other => panic!("{other:?}"),
            })
            .collect();
        assert!(allowed.contains(&built.base.join("writable/build").as_path()));
        let clone = built.clone_dir();
        assert!(!allowed.iter().any(|path| path.starts_with(&clone)));
        let written = fs::read_to_string(built.settings_path()).unwrap();
        assert!(loads(&written).unwrap() == settings);
    }

    fn copy(from: &Path, to: &Path) {
        let done = Command::new("cp").arg("-a").args([from, to]).status();
        assert!(done.unwrap().success());
    }

    #[test]
    fn test_git_status_is_empty_in_a_fresh_clone_and_in_a_cp_a_copy_of_it() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let copied = fixture.dir.path().join("copy");
        copy(&built.clone_dir(), &copied);
        for clone in [built.clone_dir(), copied] {
            assert_eq!(git(&clone, &["status", "--porcelain"]), "");
        }
    }

    #[test]
    fn test_the_copy_rule_gives_each_copy_its_own_folder_holding_what_the_clones_held() {
        let fixture = Fixture::new();
        let built = fixture.build();
        fs::write(built.at("build/seed"), "s").unwrap();
        let copies = ["copy0", "copy1"].map(|name| fixture.dir.path().join(name));
        for copied in &copies {
            copy(&built.clone_dir(), copied);
            for name in &built.writable {
                // The rule that the prompt gives.
                fs::remove_file(copied.join(name)).unwrap();
                fs::create_dir(copied.join(name)).unwrap();
                copy(&built.at(name).join("."), &copied.join(name));
            }
        }
        let read = |path: PathBuf| fs::read_to_string(path).unwrap();
        assert_eq!(read(copies[0].join("build/seed")), "s");
        fs::write(copies[0].join("build/only-in-0"), "0").unwrap();
        assert!(!copies[1].join("build/only-in-0").exists());
        assert!(!built.at("build/only-in-0").exists());
        fs::write(copies[0].join("build/seed"), "changed").unwrap();
        assert_eq!(read(built.at("build/seed")), "s");
        assert!(!copies[0].join("build").is_symlink());
    }

    #[test]
    fn test_the_prompt_states_the_links_the_copy_rule_and_the_rmtree_limit() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let facts = fr::PromptFacts {
            clone_dir: &built.clone_dir(),
            output_dir: &built.out(),
            head: &fixture.candidate.head,
            checklist_blob: "b",
            writable: &built.writable,
            refused: &built.refused,
            timeout_seconds: 60,
            limits: &fr::SANDBOX_LIMITS,
        };
        let text = fr::tester_prompt(&[], &facts);
        for needle in [
            "each a link to a folder outside the clone",
            "rm <copy>/<name> && mkdir <copy>/<name> && cp -a <clone>/<name>/. <copy>/<name>/",
            "A copy that is edited, except by that step, is a tester fault.",
            "`shutil.rmtree('build')`",
            "a sandbox limit (`environment`), not a product `defect`",
        ] {
            assert!(text.contains(needle), "{needle}");
        }
    }

    #[test]
    fn test_the_launchers_are_scripts_the_controller_wrote_with_mode_0755() {
        let fixture = Fixture::new();
        let built = fixture.build();
        for name in fr::FAKE_PROGRAMS {
            let path = built.bin_dir().join(name);
            assert_eq!(path.metadata().unwrap().mode() & 0o7777, 0o755);
            let text = fs::read_to_string(path).unwrap();
            assert!(text.starts_with("#!/bin/sh\n"));
            let run = format!("exec /usr/bin/python3 -P -m controller.sandbox_fakes.{name} ");
            assert!(text.contains(&run), "{text}");
        }
    }

    #[test]
    fn test_the_environment_has_the_sandbox_path_and_the_git_restrictions() {
        let fixture = Fixture::new();
        let env = fixture.build().environment();
        let of = |name: &str| env[std::ffi::OsStr::new(name)].to_str().unwrap();
        assert!(of("PATH").ends_with(&format!(":{}", fr::SYSTEM_PATH)));
        assert_eq!(of("GIT_ALLOW_PROTOCOL"), "file");
        assert_eq!(of("GIT_SSH_COMMAND"), "false");
        assert_eq!(of("PYTHONDONTWRITEBYTECODE"), "1");
        for name in ["HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME"] {
            assert!(of(name).contains("/functional/"));
        }
    }

    #[test]
    fn test_tmpdir_is_a_short_private_folder_removed_with_the_sandbox() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let tmp = &built.tmp;
        assert_eq!(built.environment()[std::ffi::OsStr::new("TMPDIR")], **tmp);
        assert_eq!(tmp.parent().unwrap(), fixture.short);
        let name = tmp.file_name().unwrap().to_str().unwrap();
        assert!(name.starts_with(fr::TMP_PREFIX));
        assert_eq!(tmp.metadata().unwrap().mode() & 0o777, 0o700);
        assert!(built.scratch_dirs().contains(tmp));
        fr::remove_sandbox(&fixture.runtime(), built.job_id.as_ref()).unwrap();
        assert!(!tmp.exists() && !built.base.exists());
    }

    #[test]
    fn test_the_bridge_socket_paths_fit_the_limit_at_any_runtime_depth() {
        let fixture = Fixture::new();
        let deep = format!("{}/{}/state", "d".repeat(60), "e".repeat(60));
        let deep = fixture.runtime().join(deep);
        let roots = [fixture.short.clone()];
        let built = fixture.build_at(&deep, &fixture.candidate, &roots).unwrap();
        let socket = format!("claude-socks-{}.sock", "0".repeat(16));
        let longest = built.tmp.join(socket).as_os_str().len();
        assert!(longest <= fr::SOCKET_PATH_LIMIT);
        assert_eq!(longest, fr::longest_socket_path(&built.tmp));
    }

    #[test]
    fn test_no_short_enough_folder_ends_at_unavailable_and_leaves_nothing() {
        let fixture = Fixture::new();
        let long = fixture.dir.path().join("r".repeat(90));
        fs::create_dir(&long).unwrap();
        let roots = [long.clone()];
        let answer = fixture.build_at(&fixture.runtime(), &fixture.candidate, &roots);
        let message = fixture.unavailable(answer, fr::UNAVAILABLE_ENFORCEMENT);
        // `/wcf-` with 8 characters, and `/claude-socks-<16>.sock`.
        let length = long.as_os_str().len() + 13 + 35;
        assert!(message.contains("at most 107 bytes"));
        assert!(message.contains(&format!("a socket path would be {length} bytes")));
        assert_eq!(entries(&long), 0);
    }

    #[test]
    fn test_removal_does_not_depend_on_the_later_environment() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let record = fs::read_to_string(built.base.join(fr::TMP_RECORD)).unwrap();
        assert_eq!(Path::new(&record), built.tmp);
        fr::remove_short_tmp(&built.base).unwrap();
        assert!(!built.tmp.exists() && built.base.exists());
    }

    #[test]
    fn test_a_record_naming_something_else_removes_nothing() {
        let dir = Folder::new();
        let keep = dir.path().join("precious");
        fs::create_dir(&keep).unwrap();
        let record = format!("functional/j/{}", fr::TMP_RECORD);
        dir.write(&record, keep.to_str().unwrap());
        fr::remove_short_tmp(&dir.path().join("functional/j")).unwrap();
        assert!(keep.exists());
    }

    #[test]
    fn test_a_failed_tracking_record_removes_the_new_folder() {
        let fixture = Fixture::new();
        fixture.dir.write("rt/functional/job", "");
        let roots = [fixture.short.clone()];
        let answer = fr::make_short_tmp(&fixture.runtime(), "job", &roots);
        assert!(matches!(answer, Err(ReviewError::Raised(_))));
        assert_eq!(entries(&fixture.short), 0);
    }

    #[test]
    fn test_the_socket_limit_counts_encoded_bytes() {
        let wide = format!("/tmp/{}", "\u{e9}".repeat(30));
        let length = 5 + 60 + 1 + fr::SOCKET_NAME_LENGTH;
        assert_eq!(fr::longest_socket_path(Path::new(&wide)), length);
        // 60 bytes, of which 30 characters would fit.
        let fixture = Fixture::new();
        let root = fixture.short.join("\u{e9}".repeat(30));
        fs::create_dir(&root).unwrap();
        let answer = fr::make_short_tmp(&fixture.runtime(), "job", std::slice::from_ref(&root));
        assert!(matches!(answer, Err(ReviewError::Refused(_))));
        assert_eq!(entries(&root), 0);
    }

    #[test]
    fn test_a_failed_build_removes_its_short_tmpdir() {
        let fixture = Fixture::new();
        let mut candidate = fixture.candidate.clone();
        candidate.branch = "a..b".to_owned();
        let answer = fixture.try_build(&candidate);
        fixture.unavailable(answer, fr::UNAVAILABLE_ENFORCEMENT);
    }

    #[test]
    fn an_interrupted_build_leaves_nothing() {
        let fixture = Fixture::new();
        let plan = fr::SandboxPlan {
            runtime_root: &fixture.runtime(),
            job_id: "job",
            work_item_id: "item-1",
            operator_home: Path::new("/op"),
            account_file: Path::new("/op.json"),
            interpreter: fr::Interpreter {
                python: "python3".as_ref(),
                package_parent: Path::new("/p"),
            },
            tmp_roots: std::slice::from_ref(&fixture.short),
        };
        for check in [1, 2, 5, 9, 13] {
            let interrupts = Interrupts::at_checks(&[check]);
            let answer = fr::build_sandbox(&fixture.candidate, &plan, &interrupts);
            assert!(matches!(answer, Err(ReviewError::Interrupted)), "{check}");
            assert_eq!(entries(&fixture.area()) + entries(&fixture.short), 0);
        }
    }

    #[test]
    fn test_a_crlf_eol_rule_ends_at_unavailable_before_launch() {
        let fixture = Fixture::new();
        let files = [(".gitattributes", "*.txt text eol=crlf\n")];
        let head = make_repo(&fixture.dir, "crlf", &files);
        let candidate = capture(&fixture.dir.path().join("crlf"), &head);
        let answer = fixture.try_build(&candidate);
        let message = fixture.unavailable(answer, fr::UNAVAILABLE_CLONE_MISMATCH);
        assert!(message.contains("src/data.txt"));
    }

    #[test]
    fn test_core_autocrlf_ends_at_unavailable_before_launch() {
        // The clone turns the conversion off, so the file that a conversion changes arrives as it is.
        let fixture = Fixture::new();
        let head = make_repo(&fixture.dir, "auto", &[("win.txt", "a\r\nb\r\n")]);
        let repo = fixture.dir.path().join("auto");
        git(&repo, &["config", "core.autocrlf", "true"]);
        let built = fixture.try_build(&capture(&repo, &head)).unwrap();
        let config = git(&built.clone_dir(), &["config", "core.autocrlf"]);
        assert_eq!(config, "false");
        assert_eq!(fs::read(built.at("win.txt")).unwrap(), b"a\r\nb\r\n");
        // A converted checkout is a difference.
        fs::write(built.at("win.txt"), "a\nb\n").unwrap();
        assert_eq!(built.check(), ["differs: win.txt"]);
    }

    #[test]
    fn the_sweep_removes_the_sandboxes_of_one_item() {
        let fixture = Fixture::new();
        let (one, two) = (fixture.build(), fixture.build());
        fs::write(two.base.join("ITEM"), "item-2").unwrap();
        let removed = fr::sweep_kept(&fixture.runtime(), "item-1").unwrap();
        assert_eq!(removed, [&*one.job_id]);
        assert!(!one.base.exists() && !one.tmp.exists());
        assert!(two.base.exists() && two.tmp.exists());
        let refused = runtime::remove_tree(&fixture.runtime(), "../repo", &[]);
        assert!(refused.is_err());
    }
}

mod binding_test {
    use super::*;

    type Change = fn(&Built);

    fn bound(change: impl Fn(&Built)) -> Vec<String> {
        let fixture = Fixture::new();
        let built = fixture.build();
        change(&built);
        built.check()
    }

    fn write(built: &Built, name: &str, text: &str) {
        let path = built.at(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn has(problems: &[String], problem: &str) {
        let found = problems.iter().any(|found| found == problem);
        assert!(found, "{problem}: {problems:?}");
    }

    #[test]
    fn test_each_binding_case_is_refused() {
        let cases: [(&str, Change); 6] = [
            ("differs: src/app.py", |b| {
                write(b, "src/app.py", "print('edited')\n");
            }),
            ("extra file: new.py", |b| write(b, "new.py", "x\n")),
            ("differs: docs/ACTIVE_MILESTONE.md", |b| {
                append(&b.at("docs/ACTIVE_MILESTONE.md"), " ");
            }),
            ("missing: src/data.txt", |b| {
                fs::remove_file(b.at("src/data.txt")).unwrap();
            }),
            ("differs: tool.sh", |b| set_mode(&b.at("tool.sh"), 0o644)),
            ("differs: link", |b| {
                fs::remove_file(b.at("link")).unwrap();
                symlink("docs", b.at("link")).unwrap();
            }),
        ];
        for (problem, change) in cases {
            assert_eq!(bound(change), [problem]);
        }
    }

    #[test]
    fn test_the_controllers_own_links_pass_and_every_other_change_to_them_is_a_difference() {
        fn unlink(built: &Built) {
            fs::remove_file(built.at("build")).unwrap();
        }
        assert_eq!(bound(|_| ()), [""; 0]);
        let cases: [Change; 6] = [
            unlink,
            |b| {
                unlink(b);
                symlink(b.writable_dir().join("__pycache__"), b.at("build")).unwrap();
            },
            |b| {
                unlink(b);
                fs::create_dir(b.at("build")).unwrap();
            },
            |b| {
                unlink(b);
                write(b, "build", "x");
            },
            |b| symlink("/etc", b.at("extra-link")).unwrap(),
            |b| symlink(b.writable_dir().join("build"), b.at("extra-link")).unwrap(),
        ];
        for (index, change) in cases.into_iter().enumerate() {
            let problems = bound(change);
            let named = |p: &String| p.contains("build") || p.contains("extra-link");
            assert!(problems.iter().any(named), "{index}: {problems:?}");
        }
    }

    #[test]
    fn test_a_symlink_inside_a_writable_folder_is_not_walked() {
        let change = |b: &Built| symlink("/etc", b.writable_dir().join("build/any")).unwrap();
        assert_eq!(bound(change), [""; 0]);
    }

    #[test]
    fn test_the_walk_without_links_is_usable_on_a_bare_clone() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let walk = |links: &fr::Links| {
            let (clone, check_dir) = (built.clone_dir(), built.check_dir());
            let never = Interrupts::never();
            fr::walk_differences(&clone, &built.candidate, &check_dir, links, &never).unwrap()
        };
        let problems = walk(&fr::Links::new());
        assert!(problems.iter().any(|p| p.contains("build")));
        assert_eq!(walk(&built.writable_links()), [""; 0]);
    }

    #[test]
    fn test_a_moved_head_is_refused() {
        let commit = ["commit", "-q", "--allow-empty", "-m", "moved"];
        let problems = bound(|b| drop(git(&b.clone_dir(), &commit)));
        has(&problems, "clone ref refs/heads/main changed");
    }

    #[test]
    fn test_an_ignored_build_output_file_and_a_writable_location_are_allowed() {
        let problems = bound(|b| {
            write(b, "build/out.o", "o");
            write(b, "__pycache__/m.cpython-312.pyc", "c");
            write(b, "src/x.pyc", "c");
        });
        assert_eq!(problems, [""; 0]);
    }

    #[test]
    fn test_a_symlink_matching_an_ignore_rule_is_still_a_difference() {
        let change =
            |b: &Built| symlink(b.writable_dir().join("build"), b.at("src/extra.pyc")).unwrap();
        has(&bound(change), "extra file: src/extra.pyc");
    }

    #[test]
    fn test_a_tester_that_only_refreshes_the_index_and_writes_logs_still_passes() {
        let problems = bound(|b| {
            let clone = b.clone_dir();
            git(&clone, &["status", "--porcelain"]);
            git(&clone, &["update-index", "--refresh"]);
            write(b, ".git/FETCH_HEAD", "fetch\n");
            write(b, ".git/logs/extra", "log\n");
            write(b, "build/blob", "new blob\n");
            git(&clone, &["hash-object", "-w", "build/blob"]);
        });
        assert_eq!(problems, [""; 0]);
    }

    #[test]
    fn test_git_cases_a_config_that_would_run_code_is_itself_the_failure() {
        let fixture = Fixture::new();
        let built = fixture.build();
        let marker = fixture.dir.path().join("ran");
        let run = format!("touch {}", marker.display());
        let config = format!(
            "[diff]\n\texternal = {run}\n[core]\n\tfsmonitor = {run}\n[filter \"x\"]\n\tclean = {run}\n\
             [alias]\n\tst = !{run}\n"
        );
        append(&built.at(".git/config"), &config);
        has(&built.check(), ".git/config: changed");
        assert!(!marker.exists());
    }

    #[test]
    fn test_git_cases_a_hook_or_info_attributes_is_the_failure() {
        let problems = bound(|b| {
            write(b, ".git/hooks/post-checkout", "#!/bin/sh\n");
            write(b, ".git/info/attributes", "* diff=x\n");
        });
        has(&problems, ".git/hooks/post-checkout: added");
        has(&problems, ".git/info/attributes: added");
    }

    #[test]
    fn test_git_cases_skip_worktree_and_assume_unchanged_do_not_hide_an_edit() {
        for flag in ["--skip-worktree", "--assume-unchanged"] {
            let problems = bound(|b| {
                write(b, "src/app.py", "print('hidden edit')\n");
                git(&b.clone_dir(), &["update-index", flag, "src/app.py"]);
            });
            has(&problems, "differs: src/app.py");
        }
    }

    #[test]
    fn test_git_cases_info_exclude_and_an_untracked_gitignore_do_not_hide_a_file() {
        let problems = bound(|b| {
            write(b, ".git/info/exclude", "hidden.py\n");
            write(b, "hidden.py", "x\n");
            write(b, "sub/.gitignore", "*\n");
            write(b, "sub/tool.py", "x\n");
        });
        has(&problems, "extra file: hidden.py");
        has(&problems, "unlisted .gitignore: sub/.gitignore");
        has(&problems, ".git/info/exclude: changed");
    }

    #[test]
    fn test_git_cases_a_rewritten_loose_object_is_the_failure() {
        let problems = bound(|b| {
            let object = git(&b.clone_dir(), &["rev-parse", "HEAD"]);
            let loose = b.at(&format!(".git/objects/{}/{}", &object[..2], &object[2..]));
            set_mode(&loose, 0o644);
            fs::write(loose, "rewritten").unwrap();
        });
        let is_object = |p: &String| p.starts_with(".git/objects/") && p.ends_with("changed");
        assert!(problems.iter().any(is_object), "{problems:?}");
    }

    #[test]
    fn test_the_walk_never_follows_a_symlink_loop_or_a_link_to_a_directory_and_refuses_a_fifo() {
        let problems = bound(|b| {
            for (target, name) in [(".", "loop"), ("/usr", "to-dir"), ("loop2", "loop2")] {
                symlink(target, b.at(name)).unwrap();
            }
            mkfifo(&b.at("pipe"));
        });
        for name in ["loop", "to-dir", "loop2"] {
            has(&problems, &format!("extra file: {name}"));
        }
        has(&problems, "special file: pipe");
    }

    #[test]
    fn test_a_fifo_under_git_is_a_failure_too() {
        let problems = bound(|b| mkfifo(&b.at(".git/pipe")));
        assert!(problems.iter().any(|p| p.contains("pipe")));
    }
}
