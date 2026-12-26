//! The `workflow` binary as a process: the paths the parity cases cannot carry (an `argv[0]`
//! chosen by the caller, arguments that are not UTF-8 after a pass-through word).

#![cfg(unix)]

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::process::{Command, Output};

fn workflow(arg0: Option<&str>, args: &[&OsStr]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_workflow"));
    if let Some(a) = arg0 {
        cmd.arg0(a);
    }
    cmd.args(args)
        .env_remove("FORCE_COLOR")
        .env("NO_COLOR", "1")
        .current_dir(std::env::temp_dir())
        .output()
        .expect("the binary runs")
}

fn text(b: &[u8]) -> String {
    String::from_utf8(b.to_vec()).expect("UTF-8")
}

#[test]
fn the_version_line() {
    let want = match option_env!("WORKFLOW_RELEASE_VERSION") {
        Some(release) => format!("workflow {release}\n"),
        None => "workflow development build\n".to_owned(),
    };
    for args in [&[][..], &[OsStr::new("--version")][..]] {
        let out = workflow(None, args);
        assert_eq!(text(&out.stdout), want);
        assert!(out.stderr.is_empty());
        assert_eq!(out.status.code(), Some(0));
    }
}

#[test]
fn a_subcommand_word_that_is_not_utf8_is_a_usage_error() {
    let out = workflow(None, &[OsStr::from_bytes(b"prot\xffcol")]);
    assert!(out.stdout.is_empty());
    assert_eq!(out.status.code(), Some(2));
    assert!(text(&out.stderr).contains(
        "\nworkflow: error: unknown subcommand \"prot\\xFFcol\" (choose from 'protocol', "
    ));
}

#[test]
fn protocol_refuses_an_argument_that_is_not_utf8_as_the_alias_does() {
    let bad = OsStr::from_bytes(b"w\xff");
    let out = workflow(
        None,
        &[
            OsStr::new("protocol"),
            OsStr::new("resolve-artifact"),
            OsStr::new("--work-item"),
            bad,
            OsStr::new("--kind"),
            OsStr::new("plan"),
        ],
    );
    let want = workflow_core::protocol_cli::refuse_non_utf8(
        &[
            "resolve-artifact".to_owned(),
            "--work-item".to_owned(),
            "--kind".to_owned(),
            "plan".to_owned(),
        ],
        bad,
    );
    assert_eq!(text(&out.stdout), want.stdout);
    assert_eq!(text(&out.stderr), want.stderr);
    assert_eq!(out.status.code(), Some(want.status));
    assert_eq!(want.status, 2);
}

#[test]
fn state_refuses_an_argument_that_is_not_utf8_naming_the_prog() {
    let bad = OsString::from(OsStr::from_bytes(b"w\xff"));
    for (arg0, prog) in [
        (None, "workflow state"),
        (Some("/r/scripts/workflow_state.py"), "workflow_state.py"),
    ] {
        let out = workflow(
            arg0,
            &[OsStr::new("state"), OsStr::new("--acceptance-gate"), &bad],
        );
        assert!(out.stdout.is_empty());
        assert_eq!(
            text(&out.stderr),
            format!(
                "{prog}: error: argument \"w\\xFF\" is not UTF-8 (refused: DIV-NONUTF8-ARGV)\n"
            )
        );
        assert_eq!(out.status.code(), Some(2));
    }
}

#[test]
fn state_prog_follows_argv0_in_usage_errors() {
    for (arg0, prog) in [
        (None, "workflow state"),
        (Some("workflow"), "workflow state"),
        (Some("/r/scripts/workflow_state.py"), "workflow_state.py"),
    ] {
        let out = workflow(arg0, &[OsStr::new("state")]);
        assert!(out.stdout.is_empty());
        assert_eq!(out.status.code(), Some(2));
        let err = text(&out.stderr);
        assert!(err.starts_with(&format!("usage: {prog} [-h]")), "{err}");
        assert!(
            err.contains(&format!("\n{prog}: error: one of the arguments")),
            "{err}"
        );
    }
}

#[test]
fn of_two_arguments_that_are_not_utf8_the_first_is_named() {
    let (first, second) = (OsStr::from_bytes(b"w\xff"), OsStr::from_bytes(b"p\xfe"));
    let out = workflow(
        None,
        &[
            OsStr::new("protocol"),
            OsStr::new("resolve-artifact"),
            OsStr::new("--work-item"),
            first,
            OsStr::new("--kind"),
            second,
        ],
    );
    let want = workflow_core::protocol_cli::refuse_non_utf8(
        &[
            "resolve-artifact".to_owned(),
            "--work-item".to_owned(),
            "--kind".to_owned(),
        ],
        first,
    );
    assert_eq!(text(&out.stdout), want.stdout);
    assert!(
        text(&out.stdout).contains("w\\\\xFF"),
        "{}",
        text(&out.stdout)
    );
    assert_eq!(out.status.code(), Some(2));

    let out = workflow(
        None,
        &[
            OsStr::new("state"),
            OsStr::new("--acceptance-gate"),
            first,
            second,
        ],
    );
    assert!(out.stdout.is_empty());
    assert_eq!(
        text(&out.stderr),
        "workflow state: error: argument \"w\\xFF\" is not UTF-8 (refused: DIV-NONUTF8-ARGV)\n"
    );
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn fingerprint_refuses_an_argument_that_is_not_utf8_naming_the_prog() {
    let (first, second) = (OsStr::from_bytes(b"w\xff"), OsStr::from_bytes(b"p\xfe"));
    for (arg0, prog) in [
        (None, "workflow fingerprint"),
        (
            Some("/r/scripts/workflow_fingerprint.py"),
            "workflow_fingerprint.py",
        ),
    ] {
        // Refused before the parse, so `-h` does not print the help; the first is named.
        let out = workflow(
            arg0,
            &[OsStr::new("fingerprint"), OsStr::new("-h"), first, second],
        );
        assert!(out.stdout.is_empty());
        assert_eq!(
            text(&out.stderr),
            format!(
                "{prog}: error: argument \"w\\xFF\" is not UTF-8 (refused: DIV-NONUTF8-ARGV)\n"
            )
        );
        assert_eq!(out.status.code(), Some(2));
    }
}

#[test]
fn fingerprint_prog_follows_argv0_in_usage_errors() {
    for (arg0, prog) in [
        (None, "workflow fingerprint"),
        (Some("workflow"), "workflow fingerprint"),
        (
            Some("/r/scripts/workflow_fingerprint.py"),
            "workflow_fingerprint.py",
        ),
    ] {
        let out = workflow(arg0, &[OsStr::new("fingerprint"), OsStr::new("--bogus")]);
        assert!(out.stdout.is_empty());
        assert_eq!(out.status.code(), Some(2));
        let err = text(&out.stderr);
        assert!(err.starts_with(&format!("usage: {prog} [-h]")), "{err}");
        assert!(
            err.ends_with(&format!(
                "\n{prog}: error: unrecognized arguments: --bogus\n"
            )),
            "{err}"
        );
    }
}

#[test]
fn fingerprint_outside_a_repository_is_the_traceback_of_git() {
    // A fresh directory: `create_dir` fails on a name that exists, so a name is never reused.
    let dir = (0u32..)
        .find_map(|n| {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = std::env::temp_dir()
                .join(format!("wf-fg3-cli-{}-{nanos:x}-{n}", std::process::id()));
            std::fs::create_dir(&dir).ok().map(|()| dir)
        })
        .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_workflow"))
        .args(["fingerprint", "--work-item-id", "wi"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_CEILING_DIRECTORIES", std::env::temp_dir())
        .current_dir(&dir)
        .output()
        .expect("the binary runs");
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(out.stdout.is_empty());
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        text(&out.stderr),
        "Traceback (most recent call last):\nsubprocess.CalledProcessError: Command '['git', \
         'rev-parse', '--show-toplevel']' returned non-zero exit status 128.\n"
    );
}

/// Without `--repo-root`, `retention` works on the repository that holds the current folder.
#[test]
fn retention_takes_the_repository_of_the_current_folder() {
    let dir = std::env::temp_dir().join(format!("workflow-ret-root-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let dir = dir.canonicalize().unwrap();
    let git = |args: &[&OsStr]| {
        let done = Command::new("git").args(args).current_dir(&dir).output();
        assert!(done.unwrap().status.success(), "{args:?}");
    };
    let [here, other, plain] = ["here", "other", "plain"].map(|name| dir.join(name));
    for repository in [&here, &other] {
        git(&["init".as_ref(), "-q".as_ref(), repository.as_ref()]);
    }
    std::fs::create_dir(&plain).unwrap();
    std::fs::create_dir(here.join("sub")).unwrap();
    let (git_dir, sub) = (other.join(".git"), here.join("sub"));
    let set: [(&str, &OsStr); 2] = [
        ("GIT_WORK_TREE", other.as_ref()),
        ("GIT_DIR", git_dir.as_ref()),
    ];
    let refusal = |cwd: &std::path::Path, set: &[(&str, &OsStr)], args: &[&OsStr]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_workflow"));
        command.args(["retention", "report"]).args(args);
        let done = command.envs(set.iter().copied()).current_dir(cwd).output();
        let done = done.unwrap();
        assert_eq!((done.status.code(), &*done.stdout), (Some(2), &b""[..]));
        text(&done.stderr).lines().next().unwrap().to_owned()
    };
    let missing = |root: &std::path::Path| {
        let state = "docs/ai-workflow/WORKFLOW_STATE.json";
        format!(
            "error: state_missing: {state} does not exist in {}",
            root.display()
        )
    };
    for cwd in [&here, &sub] {
        for set in [&set[..0], &set[..1], &set[1..], &set[..]] {
            assert_eq!(refusal(cwd, set, &[]), missing(&here));
        }
    }
    assert_eq!(refusal(&plain, &set, &[]), missing(&plain));
    let given: [&OsStr; 2] = ["--repo-root".as_ref(), other.as_ref()];
    assert_eq!(refusal(&here, &[], &given), missing(&other));

    let config = [
        "-C".as_ref(),
        here.as_os_str(),
        "config".as_ref(),
        "core.worktree".as_ref(),
        other.as_os_str(),
    ];
    git(&config);
    let mismatch = format!(
        "error: repository_mismatch: Git names {} as the repository, which does not hold the \
         current folder {}",
        other.display(),
        here.display()
    );
    assert_eq!(refusal(&here, &[], &[]), mismatch);
    assert_eq!(refusal(&here, &[], &given), missing(&other));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A caller that ignores SIGCHLD hands that on to the program.
#[test]
fn git_is_understood_whatever_the_caller_does_with_sigchld() {
    let dir = std::env::temp_dir().join(format!("workflow-sigchld-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let run = |argv: &[&str]| {
        let out = Command::new("env")
            .args(argv)
            .current_dir(&dir)
            .env("HOME", &dir)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "{argv:?} {out:?}");
    };
    run(&["git", "init", "-q"]);
    let user = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
    let commit = ["commit", "-q", "--allow-empty", "-m", "base"];
    run(&[&["git"], &user[..], &commit[..]].concat());
    let program = env!("CARGO_BIN_EXE_workflow");
    for action in ["--default-signal=CHLD", "--ignore-signal=CHLD"] {
        run(&[action, program, "prepare-review", "HEAD", "implementation"]);
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
