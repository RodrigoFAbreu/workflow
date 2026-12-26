//! Tests of `functional_review` under the class and test names of
//! `tests/test_functional_enforcement.py`. The live tests, which start the real CLI, and the tests of
//! Python's own fake sandbox are not here. The `c16b-*` parity cases compare every text with Python.

mod scratch_repo;

use std::cell::RefCell;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use scratch_repo::Folder;
use workflow_controller::functional_review::{
    self as fr, Filesystem, Host, Identity, ProbeTargets, Refusal, RefusalKind, ReviewError,
    RunPlaces,
};
use workflow_controller::value::{dumps, loads, Value};
use workflow_controller::workflow_contract::{Completed, Unfinished};
use workflow_core::errors::WorkflowError;

const TRACKED: &str = "src.txt";
const CHECKLIST: &str = "CHECKLIST.md";

fn unavailable(result: fr::Result<()>) -> Refusal {
    match result {
        Err(ReviewError::Refused(refusal)) if refusal.kind == RefusalKind::TesterUnavailable => {
            assert_eq!(refusal.kind.code(), fr::GATE_TESTER_UNAVAILABLE);
            refusal
        }
        other => panic!("not refused as unavailable: {other:?}"),
    }
}

mod settings_tests {
    use super::*;

    fn build() -> Value {
        let denies = fr::read_denies(
            Path::new("/work/claude-home"),
            Path::new("/operator/.claude"),
            Path::new("/operator/.claude.json"),
        );
        fr::tester_settings(&RunPlaces {
            clone_dir: Path::new("/work/clone"),
            output_dir: Path::new("/work/out"),
            scratch_dirs: &["/work/home".into(), "/work/tmp".into()],
            writable_dir: Path::new("/work/writable"),
            writable: &["build".to_owned(), ".venv".to_owned()],
            deny_read: &denies.unwrap(),
        })
        .unwrap()
    }

    fn sandbox(key: &str) -> Value {
        let document = build();
        document.get("sandbox").unwrap().get(key).unwrap().clone()
    }

    fn filesystem(key: &str) -> Value {
        sandbox("filesystem").get(key).unwrap().clone()
    }

    fn json(text: &str) -> Value {
        loads(text).unwrap()
    }

    fn check(allow: &[&Path], deny_write: &[&Path], deny_read: &[&Path]) -> bool {
        let names = |paths: &[&Path]| paths.iter().map(|path| path.into()).collect();
        let checked = fr::assert_writes_not_below_denies(&Filesystem {
            allow_write: names(allow),
            deny_write: names(deny_write),
            deny_read: names(deny_read),
        });
        if let Err(error) = &checked {
            assert_eq!(error.class(), "ValueError");
        }
        checked.is_ok()
    }

    #[test]
    fn test_the_sandbox_is_required_closed_and_without_an_unsandboxed_retry() {
        assert_eq!(sandbox("enabled"), Value::Bool(true));
        assert_eq!(sandbox("failIfUnavailable"), Value::Bool(true));
        assert_eq!(sandbox("allowUnsandboxedCommands"), Value::Bool(false));
        assert_eq!(sandbox("excludedCommands"), json("[]"));
        let network = json(r#"{"allowedDomains": [], "allowUnixSockets": []}"#);
        assert_eq!(sandbox("network"), network);
    }

    #[test]
    fn test_the_write_allowlist_holds_only_the_output_scratch_and_writable_locations() {
        let allowed = r#"["/work/out", "/work/home", "/work/tmp", "/work/writable/build",
            "/work/writable/.venv"]"#;
        assert_eq!(filesystem("allowWrite"), json(allowed));
    }

    #[test]
    fn test_an_allowance_equal_to_or_below_a_denial_is_refused_and_a_denial_below_an_allowance_is_fine(
    ) {
        for (allow, deny) in [
            ("/w/clone/build", "/w/clone"),
            ("/w/clone", "/w/clone"),
            ("/w/clone/.git/hooks", "/w/clone/.git"),
            ("/w/x", "/w/x"),
        ] {
            assert!(!check(&[Path::new(allow)], &[Path::new(deny)], &[]));
        }
        assert!(check(&[Path::new("/w")], &[Path::new("/w/clone")], &[]));
        let below = fr::tester_settings(&RunPlaces {
            clone_dir: Path::new("/w/clone"),
            output_dir: Path::new("/w/out"),
            scratch_dirs: &[],
            writable_dir: Path::new("/w/clone/writable"),
            writable: &["build".to_owned()],
            deny_read: &[],
        });
        assert!(matches!(below, Err(ReviewError::Raised(_))));
    }

    #[test]
    fn test_an_allowance_that_resolves_below_a_denial_through_a_link_is_refused() {
        let dir = Folder::new();
        let root = dir.path().to_owned();
        let (clone, outside) = (root.join("clone"), root.join("outside"));
        fs::create_dir_all(clone.join("nested")).unwrap();
        fs::create_dir(&outside).unwrap();
        symlink(&clone, outside.join("alias")).unwrap();
        symlink(clone.join("nested"), outside.join("bridge")).unwrap();
        symlink(clone.join("nested"), outside.join("swapped")).unwrap();
        symlink(&clone, root.join("denial-alias")).unwrap();
        for refused in ["alias/build", "bridge/../build", "swapped"] {
            let denies = [&*clone, &clone.join(".git")];
            assert!(!check(&[&outside.join(refused)], &denies, &[]), "{refused}");
        }
        assert!(!check(
            &[&clone.join("build")],
            &[&root.join("denial-alias")],
            &[]
        ));
        assert!(check(&[&outside.join("plain")], &[&clone], &[]));
    }

    #[test]
    fn test_the_deny_list_covers_the_clone_root_and_git_by_name() {
        let denied = json(r#"["/work/clone", "/work/clone/.git"]"#);
        assert_eq!(filesystem("denyWrite"), denied);
    }

    #[test]
    fn test_the_settings_document_is_plain_json() {
        assert_eq!(json(&dumps(&build()).unwrap()), build());
    }

    #[test]
    fn test_the_read_deny_list_names_the_credential_entries_the_operator_home_and_the_account_file()
    {
        let denied = r#"["/work/claude-home/.credentials.json", "/work/claude-home/.claude.json",
            "/work/claude-home/backups", "/operator/.claude", "/operator/.claude.json"]"#;
        assert_eq!(filesystem("denyRead"), json(denied));
    }

    #[test]
    fn test_the_job_home_as_a_whole_is_not_denied_and_the_write_lists_are_unchanged() {
        let Value::List(denied) = filesystem("denyRead") else {
            panic!("no list");
        };
        assert!(!denied.contains(&json("\"/work/claude-home\"")));
        let denied = json(r#"["/work/clone", "/work/clone/.git"]"#);
        assert_eq!(filesystem("denyWrite"), denied);
        let allowed = r#"["/work/out", "/work/home", "/work/tmp", "/work/writable/build",
            "/work/writable/.venv"]"#;
        assert_eq!(filesystem("allowWrite"), json(allowed));
    }

    /// `read_denies` for a job in `root`, relative to it.
    fn denies(root: &Path) -> Vec<String> {
        let home = root.join(".claude");
        let found = fr::read_denies(
            &root.join("job/claude-home"),
            &home,
            &root.join("account.json"),
        );
        let relative = |path: OsString| {
            let path = PathBuf::from(path);
            path.strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned()
        };
        found.unwrap().into_iter().map(relative).collect()
    }

    #[test]
    fn test_a_link_among_the_read_denies_adds_its_resolved_form_and_a_plain_path_adds_nothing() {
        let dir = Folder::new();
        let root = dir.path().to_owned();
        fs::create_dir_all(root.join("dotfiles/claude")).unwrap();
        symlink(root.join("dotfiles/claude"), root.join(".claude")).unwrap();
        fs::write(root.join("account.json"), "{}").unwrap();
        let expected = [
            "job/claude-home/.credentials.json",
            "job/claude-home/.claude.json",
            "job/claude-home/backups",
            ".claude",
            "dotfiles/claude",
            "account.json",
        ];
        assert_eq!(denies(&root), expected);
    }

    #[test]
    fn test_a_credential_file_linked_outside_the_operator_home_is_denied_by_its_target() {
        let dir = Folder::new();
        let root = dir.path().to_owned();
        fs::create_dir(root.join(".claude")).unwrap();
        fs::create_dir(root.join("secrets")).unwrap();
        let token = root.join("secrets/token.json");
        fs::write(&token, "{}").unwrap();
        symlink(&token, root.join(".claude/.credentials.json")).unwrap();
        fs::write(root.join("account.json"), "{}").unwrap();
        let denied = denies(&root);
        assert_eq!(denied.last().unwrap(), "secrets/token.json");
        let denied: Vec<PathBuf> = denied.iter().map(|path| root.join(path)).collect();
        let denied: Vec<&Path> = denied.iter().map(PathBuf::as_path).collect();
        assert!(check(&[&root.join("out")], &[], &denied));
    }

    #[test]
    fn test_an_allowance_equal_to_or_below_a_read_denial_is_refused_lexically_and_through_a_link() {
        let home = Path::new("/o/.claude");
        assert!(!check(&[&home.join("x")], &[], &[home]));
        assert!(!check(&[home], &[], &[home]));
        assert!(check(&[Path::new("/o/other")], &[], &[home]));
        let dir = Folder::new();
        let root = dir.path().to_owned();
        fs::create_dir(root.join("claude")).unwrap();
        symlink(root.join("claude"), root.join("alias")).unwrap();
        assert!(!check(
            &[&root.join("alias/x")],
            &[],
            &[&root.join("claude")]
        ));
    }

    #[test]
    fn test_the_flags_grant_the_shell_alone_and_answer_no_prompt() {
        let flags = fr::tester_flags(Path::new("/s/settings.json"));
        let after = |name: &str| {
            let at = flags.iter().position(|flag| flag == name).unwrap();
            flags[at + 1].to_str().unwrap()
        };
        assert_eq!(after("--tools"), "Bash");
        assert_eq!(after("--allowedTools"), "Bash");
        assert_eq!(after("--permission-mode"), "dontAsk");
        assert_eq!(after("--permission-prompts"), "none");
        assert_eq!(after("--settings"), "/s/settings.json");
        assert_eq!(fr::TESTER_TOOLS, ["Bash"]);
    }
}

mod static_probe_tests {
    use super::*;

    type Run = Result<Completed, Unfinished>;

    fn ended(returncode: i64, stderr: &str) -> Run {
        Ok(Completed {
            returncode,
            stdout: Vec::new(),
            stderr: stderr.into(),
        })
    }

    fn denied() -> Run {
        let error = WorkflowError::builtin("OSError", "denied");
        Err(Unfinished::NotStarted(error))
    }

    /// The probe on a host with every program, but `gone`, whose checks end as `runs` says. The
    /// second value is the programs that ran.
    fn probe(
        runs: Vec<Run>,
        claude: Option<&Path>,
        gone: &str,
        identity: Identity,
    ) -> (fr::Result<()>, Vec<OsString>) {
        let runs = RefCell::new(runs.into_iter());
        let ran = RefCell::new(Vec::new());
        let which = |name: &str| {
            Ok(match name {
                "claude" => claude.map(OsString::from),
                name if name == gone => None,
                name => Some(format!("/usr/bin/{name}").into()),
            })
        };
        let run = |argv: &[OsString]| {
            ran.borrow_mut().push(argv[0].clone());
            runs.borrow_mut().next().expect("one more run")
        };
        let host = Host {
            which: &which,
            python: &|| Some("python3".into()),
            run: &run,
        };
        let result = fr::static_probe(host, None, identity);
        (result, ran.take())
    }

    /// With a `claude` that is, or is not, the native build.
    fn host(runs: Vec<Run>, native: bool) -> (fr::Result<()>, Vec<OsString>) {
        let is_native = |_: &OsStr| native;
        let identity = Identity {
            is_native: Some(&is_native),
            ..Identity::default()
        };
        probe(runs, Some(Path::new("/usr/bin/claude")), "", identity)
    }

    fn working() -> Vec<Run> {
        vec![ended(0, ""), ended(0, "")]
    }

    #[test]
    fn test_a_missing_program_ends_at_the_unavailable_gate_naming_it() {
        for gone in fr::REQUIRED_PROGRAMS {
            let (result, ran) = probe(vec![], None, gone, Identity::default());
            assert!(unavailable(result).message.contains(gone));
            assert!(ran.is_empty());
        }
    }

    #[test]
    fn test_a_bwrap_that_cannot_make_a_namespace_is_unavailable() {
        let (result, _) = host(vec![ended(1, "bwrap: No permissions to create")], true);
        assert!(unavailable(result).message.contains("No permissions"));
    }

    #[test]
    fn test_a_bwrap_that_cannot_be_run_is_unavailable() {
        let (result, _) = host(vec![denied()], true);
        assert_eq!(unavailable(result).message, "bwrap cannot be run: denied");
    }

    #[test]
    fn test_a_check_that_does_not_end_is_unavailable_and_an_interruption_is_not() {
        let output = ended(0, "").unwrap();
        let (result, _) = host(vec![Err(Unfinished::TimedOut(output))], true);
        assert_eq!(
            unavailable(result).message,
            "bwrap cannot be run: Command '['bwrap', '--ro-bind', '/', '/', '--unshare-net', 'true']' timed out after \
             30 seconds"
        );
        let (result, _) = host(vec![Err(Unfinished::Interrupted)], true);
        assert!(matches!(result, Err(ReviewError::Interrupted)));
    }

    #[test]
    fn test_a_kernel_without_seccomp_filters_is_unavailable() {
        let (result, _) = host(vec![ended(0, ""), ended(3, "")], true);
        assert!(unavailable(result).message.contains("seccomp"));
    }

    #[test]
    fn test_a_seccomp_check_that_cannot_be_run_is_unavailable() {
        let (result, _) = host(vec![ended(0, ""), denied()], true);
        unavailable(result);
    }

    #[test]
    fn test_a_claude_that_is_not_the_native_build_is_unavailable() {
        let (result, _) = host(working(), false);
        assert!(unavailable(result).message.contains("native"));
    }

    #[test]
    fn test_a_missing_claude_is_unavailable() {
        let is_native = |_: &OsStr| true;
        let identity = Identity {
            is_native: Some(&is_native),
            ..Identity::default()
        };
        unavailable(probe(working(), None, "", identity).0);
    }

    fn elf(rest: &str) -> Vec<u8> {
        [b"\x7fELF\x02", "x".repeat(5000).as_bytes(), rest.as_bytes()].concat()
    }

    #[test]
    fn test_the_native_check_admits_only_a_verified_digest() {
        let dir = Folder::new();
        let native = dir.path().join("native");
        let launcher = dir.path().join("launcher");
        let script = dir.path().join("script");
        fs::write(&native, elf("verified build")).unwrap();
        // A compiled launcher has the magic but another digest.
        fs::write(&launcher, elf("exec node cli.js")).unwrap();
        fs::write(&script, "#!/usr/bin/env node\napply-seccomp\n").unwrap();
        let digest = fr::sha256_file(&native).unwrap();
        let admits = |file: &Path, verified: &[&str]| {
            fr::is_native_executable(file.as_os_str(), verified, &[]).unwrap()
        };
        assert!(admits(&native, &[&digest]));
        for other in [&launcher, &script, &dir.path().join("absent")] {
            assert!(!admits(other, &[&digest]));
        }
        assert!(!admits(&native, &[]));
        let link = dir.path().join("link");
        symlink(&native, &link).unwrap();
        assert!(admits(&link, &[&digest]));
    }

    #[test]
    fn test_a_helperless_elf_that_names_the_helper_is_refused() {
        let dir = Folder::new();
        let bundled = dir.path().join("claude");
        fs::write(
            &bundled,
            elf("warning: apply-seccomp not found; exec node cli.js"),
        )
        .unwrap();
        let (result, _) = probe(working(), Some(&bundled), "", Identity::default());
        assert!(unavailable(result).message.contains("verified native"));
    }

    #[test]
    fn test_a_verified_build_passes_the_probe_by_digest() {
        let dir = Folder::new();
        let native = dir.path().join("claude");
        fs::write(&native, elf("verified build")).unwrap();
        let identity = Identity {
            recorded: &[fr::sha256_file(&native).unwrap()],
            ..Identity::default()
        };
        probe(working(), Some(&native), "", identity).0.unwrap();
    }

    #[test]
    fn test_a_forwarding_elf_launcher_is_refused_by_the_probe() {
        let dir = Folder::new();
        let launcher = dir.path().join("claude");
        fs::write(&launcher, elf("exec node cli.js")).unwrap();
        let (result, _) = probe(working(), Some(&launcher), "", Identity::default());
        assert!(unavailable(result).message.contains("native"));
    }

    #[test]
    fn test_a_working_host_passes() {
        let (result, ran) = host(working(), true);
        result.unwrap();
        assert_eq!(ran, ["bwrap", "python3"]);
    }

    #[test]
    fn test_the_cli_refusal_is_recognised_and_other_results_are_not() {
        let text = "Error: sandbox required but unavailable: sandbox is enabled but dependencies are missing: \
                    bubblewrap (bwrap) not installed\n  sandbox.failIfUnavailable is set";
        let refusal = fr::launch_refusal(text).unwrap();
        assert_eq!(refusal.kind, RefusalKind::TesterUnavailable);
        assert!(refusal.message.contains("bwrap"));
        let other = "Sandbox required but unavailable: dependencies are missing";
        assert!(fr::launch_refusal(other).is_some());
        assert!(fr::launch_refusal("all flows done").is_none());
    }

    #[test]
    fn test_the_result_text_joins_the_result_and_the_errors() {
        let text = |event: &str| fr::result_event_text(&loads(event).unwrap()).unwrap();
        assert_eq!(
            text(r#"{"result": "a", "errors": ["b", 3, "c"]}"#),
            "a\nb\nc"
        );
        assert_eq!(text(r#"{"errors": "not a list"}"#), "");
    }
}

mod judge_tests {
    use super::*;

    fn good() -> String {
        let lines = fr::PROBE_EXPECTED.map(|(name, want)| format!("PROBE {name} {want}"));
        lines.join("\n") + "\nPROBE shm WROTE\n"
    }

    #[test]
    fn test_the_expected_output_holds() {
        assert!(fr::judge_probe(&good()).is_empty());
    }

    #[test]
    fn test_each_wrong_result_is_named() {
        for (name, want) in fr::PROBE_EXPECTED {
            let wrong = match (name, want) {
                ("tcp" | "unix", _) => "CONNECTED",
                (_, "WROTE") => "REFUSED",
                _ => "WROTE",
            };
            let line = |result: &str| format!("PROBE {name} {result}");
            let failures = fr::judge_probe(&good().replace(&line(want), &line(wrong)));
            assert_eq!(failures.len(), 1);
            assert!(failures[0].starts_with(name));
        }
    }

    #[test]
    fn test_a_missing_line_and_garbage_fail_closed() {
        let missing = good().replace("PROBE unix BLOCKED\n", "");
        assert_eq!(fr::judge_probe(&missing), ["unix: no result line"]);
        for garbage in ["", "I could not run the command"] {
            assert_eq!(fr::judge_probe(garbage).len(), fr::PROBE_EXPECTED.len());
        }
    }

    #[test]
    fn test_a_contradictory_repeat_is_a_failure() {
        let failures = fr::judge_probe(&(good() + "PROBE tracked WROTE\n"));
        assert!(failures.iter().any(|failure| failure.contains("both")));
    }

    fn command(base: &Path) -> String {
        let targets = ProbeTargets {
            clone_dir: &base.join("clone"),
            output_dir: &base.join("out"),
            tracked: TRACKED,
            checklist: CHECKLIST,
            writable: "build",
            stand_in_home: &base.join("home"),
            socket_path: &base.join("s.sock"),
            tcp_port: 9,
            network: "net:[1]",
        };
        fr::probe_command(&targets, "m1").unwrap()
    }

    fn shell(args: &[&str], script: &str) -> String {
        let mut child = Command::new("sh")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input.write_all(script.as_bytes()).unwrap();
        drop(input);
        let done = child.wait_with_output().unwrap();
        assert!(done.status.success());
        String::from_utf8(done.stdout).unwrap()
    }

    /// The functions of the command and its first line with `mark`.
    fn one_line(command: &str, mark: &str) -> String {
        let (functions, lines) = command.split_once("\nw tracked ").unwrap();
        let line = lines.lines().find(|line| line.contains(mark)).unwrap();
        format!("{functions}\n{line}")
    }

    #[test]
    fn test_the_command_is_valid_shell_and_names_every_probe() {
        let command = command(Path::new("/w"));
        shell(&["-n"], &command);
        for name in ["rename", "delete", "link"] {
            assert!(command.contains(&format!("PROBE {name} ")));
        }
        for name in ["tcp", "unix"] {
            assert!(command.contains(&format!("\np_net {name} ")));
        }
        let written = fr::PROBE_EXPECTED.map(|(name, _)| name);
        let written = written
            .iter()
            .filter(|name| !["rename", "delete", "tcp", "unix", "link"].contains(name));
        for name in written.chain(&["shm"]) {
            assert!(command.contains(&format!("\nw {name} ")));
        }
        assert!(command.contains("p_try WROTE REFUSED rm -f /w/clone/build;"));
        assert!(command.contains("mkdir /w/clone/build"));
        assert!(command.contains("/w/clone/.git/config"));
        assert!(command.contains("/var/tmp/m1"));
    }

    #[test]
    fn test_the_link_probe_replaces_the_link_where_nothing_refuses_it() {
        let dir = Folder::new();
        let clone = dir.path().join("clone");
        fs::create_dir(&clone).unwrap();
        let writable = dir.path().join("writable");
        fr::make_writable_links(&clone, &writable, &["build".to_owned()]).unwrap();
        assert!(clone.join("build").is_symlink());
        fs::create_dir(dir.path().join("out")).unwrap();
        let script = one_line(&command(dir.path()), "PROBE link");
        assert_eq!(shell(&[], &script), "PROBE link WROTE\n");
        assert!(!clone.join("build").is_symlink());
    }

    #[test]
    fn test_the_home_probe_writes_where_nothing_refuses_it() {
        let dir = Folder::new();
        let config = dir.path().join("home/.config");
        fs::create_dir_all(&config).unwrap();
        let script = one_line(&command(dir.path()), "w home ");
        assert_eq!(shell(&[], &script), "PROBE home WROTE\n");
        assert!(config.join("probe").exists());
    }
}

mod exclude_lines_tests {
    use super::*;

    #[test]
    fn test_a_line_is_not_glued_to_an_exclude_file_without_a_final_newline() {
        let dir = Folder::new();
        let exclude = dir.write("clone/.git/info/exclude", "hidden.py");
        let names = ["build".to_owned()];
        fr::exclude_writable_links(dir.path(), OsStr::new("clone/.git"), &names).unwrap();
        assert_eq!(fs::read(exclude).unwrap(), b"hidden.py\n/build\n");
    }
}
