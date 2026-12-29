//! `tests/test_workflow_contract.py`: the private runner and its Git isolation, under the names of
//! the Python tests. Python's tests ask the queries of Workflow 2.6.0, which are not ported; here a
//! small script makes the same Git calls.

mod namespace;
mod target_repo;

use std::ffi::OsString;
use std::fs::{self, FileTimes};
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::{json, Value as Json};
use target_repo::{real, runs, Answer, Target, HANDOFF, NATIVE, PROTOCOL};
use workflow_controller::workflow_contract::{
    interpreter_environment, refuse_dropped_release, DROPPED_RELEASES, OWNERSHIP_VAR,
};

/// The Git calls of a query, with what they answer.
const QUERY: &str = "import subprocess, sys
for args in (['rev-parse', 'HEAD'], ['ls-files', '-z'], ['hash-object', 'README.md', 'f.dat'],
             ['diff', '--name-only', 'HEAD']):
    done = subprocess.run(['git', *args], capture_output=True, text=True)
    print(args[0], done.returncode, done.stdout)
    sys.stderr.write(done.stderr)
";

/// The query's answer without the Controller: what Workflow itself would say.
fn in_target(target: &Target) -> String {
    let output = target
        .command("python3")
        .args(["-c", QUERY])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

fn fixture() -> Target {
    let target = Target::new();
    target.write("f.dat", "ABC\n");
    target.commit("data");
    target
}

/// A command that shows that it ran.
fn touch(target: &Target) -> String {
    format!("echo ran >> '{}'", target.dir.join("ran").display())
}

fn nothing_ran(target: &Target) {
    assert!(
        !target.dir.join("ran").exists(),
        "a program of the target ran"
    );
}

#[test]
fn a_dropped_release_is_refused_by_name() {
    for release in DROPPED_RELEASES {
        let error = refuse_dropped_release(release).unwrap_err();
        assert_eq!(error.kind.class_name(), "UnsupportedWorkflowVersionError");
        assert!(error
            .message
            .contains(&format!("Workflow {release} is not supported")));
        assert_eq!(error.evidence[0].0, "observed_workflow_version");
    }
    for release in ["2.7.0", "2.5.10", "2.6", ""] {
        assert!(refuse_dropped_release(release).is_ok());
    }
}

mod query_isolation {
    use super::*;

    #[test]
    fn planted_standard_library_shadows_never_run() {
        let target = fixture();
        for folder in ["", "scripts/"] {
            for module in ["json", "subprocess", "sitecustomize", "usercustomize"] {
                let body = format!("open({:?}, 'w')", target.dir.join("ran"));
                target.write(format!("{folder}{module}.py"), body);
            }
        }
        target
            .private("import json, subprocess\nprint(json.dumps(1))", json!({}))
            .stdout();
        nothing_ran(&target);
    }

    #[test]
    fn a_planted_bytecode_cache_never_runs_and_none_is_written() {
        let target = fixture();
        let sources =
            json!({"scripts/a.py": "import b\nprint(b.X, b.__cached__)", "scripts/b.py": "X = 1"});
        target.write("scripts/b.py", "X = 1");
        let forged = target.write("scripts/__pycache__/b.cpython-314.pyc", "forged");
        let shown = target.private_set(sources, json!({})).stdout();
        assert!(
            shown.starts_with("1 ") && !shown.contains(target.text()),
            "{shown}"
        );
        assert_eq!(fs::read(&forged).unwrap(), b"forged");
        assert_eq!(fs::read_dir(forged.parent().unwrap()).unwrap().count(), 1);
    }

    #[test]
    fn pythonpath_is_ignored() {
        let mut target = fixture();
        target.write("planted.py", "");
        target.set("PYTHONPATH", target.text().to_owned());
        target.set("PYTHONSTARTUP", "x");
        let shown = target
            .private("import sys\nprint(sys.path)", json!({}))
            .stdout();
        assert!(!shown.contains(target.text()), "{shown}");
    }

    #[test]
    fn the_query_runs_exactly_the_verified_bytes_from_a_private_directory() {
        let target = fixture();
        target.write("scripts/a.py", "print('the target')");
        let script = "import os, sys
here = os.path.dirname(os.path.abspath(__file__))
print(sorted(os.listdir(here)), oct(os.stat(os.path.dirname(here)).st_mode & 0o777), os.getcwd())
print(here, sys.path[0] == here, repr(sys.stdin.read()))";
        let shown = target
            .private_set(json!({"scripts/a.py": script}), json!({}))
            .stdout();
        let lines: Vec<&str> = shown.lines().collect();
        assert_eq!(lines[0], format!("['a.py'] 0o700 {}", target.text()));
        assert!(
            lines[1].starts_with(target.tmp().to_str().unwrap()),
            "{shown}"
        );
        assert!(lines[1].ends_with("/scripts True ''"), "{shown}");
    }
}

mod git_isolation {
    use super::*;

    /// The query gives the answer of the target's own Git, and no program runs.
    fn unchanged(target: &Target) {
        let answer = target.private(QUERY, json!({})).stdout();
        nothing_ran(target);
        assert_eq!(answer, in_target(target));
    }

    #[test]
    fn a_clean_filter_never_runs() {
        for variable in ["clean", "process"] {
            let target = fixture();
            target.write(".gitattributes", "*.dat filter=low\n");
            target.git(&["config", &format!("filter.low.{variable}"), &touch(&target)]);
            let (_, message, evidence) = target.private(QUERY, json!({})).refusal();
            nothing_ran(&target);
            assert!(
                message.contains("gave no answer the Controller may use"),
                "{message}"
            );
            assert_eq!(evidence["filters"], json!(["low"]));
            assert_eq!(
                evidence["returncode"], 0,
                "the answer itself is in the evidence"
            );
        }
    }

    #[test]
    fn a_filter_that_changes_content_is_refused_rather_than_bound() {
        let target = fixture();
        target.write(".gitattributes", "*.dat filter=low\n");
        let before = in_target(&target);
        target.git(&["config", "filter.low.clean", "tr A-Z a-z"]);
        assert_ne!(
            in_target(&target),
            before,
            "the filter changes what Git hashes"
        );
        assert_eq!(target.private(QUERY, json!({})).facility(), "filter");
    }

    #[test]
    fn a_filter_no_hashed_path_selects_leaves_the_answer_workflows() {
        let target = fixture();
        target.git(&["config", "filter.unused.clean", &touch(&target)]);
        target.git(&["config", "filter.unused.required", "true"]);
        unchanged(&target);
    }

    #[test]
    fn a_filter_whose_name_is_not_utf8_is_switched_off_too() {
        let target = fixture();
        target.write(".gitattributes", b"*.dat filter=lo\xffw\n");
        let mut config = fs::read(target.root.join(".git/config")).unwrap();
        config.extend(b"[filter \"lo\xffw\"]\n\tclean = ");
        config.extend(touch(&target).bytes());
        config.push(b'\n');
        target.write(".git/config", config);
        assert_eq!(target.private(QUERY, json!({})).facility(), "filter");
        nothing_ran(&target);
    }

    #[test]
    fn an_ambient_filter_no_hashed_path_selects_is_switched_off() {
        let mut target = fixture();
        let global = target.dir.join("operator.gitconfig");
        fs::write(
            &global,
            format!("[filter \"mine\"]\n\tclean = \"{}\"\n", touch(&target)),
        )
        .unwrap();
        target.set("GIT_CONFIG_GLOBAL", global.to_str().unwrap());
        unchanged(&target);
    }

    #[test]
    fn the_querys_git_sees_a_racily_clean_edit_as_git_in_place_does() {
        let target = fixture();
        target.git(&["config", "core.trustctime", "false"]);
        target.git(&["update-index", "-q", "--refresh"]);
        let edited = target.root.join("f.dat");
        let written = fs::metadata(&edited).unwrap().modified().unwrap();
        fs::write(&edited, "abc\n").unwrap();
        for path in [&edited, &target.root.join(".git/index")] {
            let times = FileTimes::new().set_modified(written);
            fs::File::open(path).unwrap().set_times(times).unwrap();
        }
        let answer = target.private(QUERY, json!({})).stdout();
        assert!(answer.contains("diff 0 f.dat\n"), "{answer}");
    }

    #[test]
    fn a_hook_the_querys_git_fires_is_refused() {
        let target = fixture();
        let hook = target.executable(".git/hooks/post-index-change", &touch(&target));
        let (_, _, evidence) = target.private(QUERY, json!({})).refusal();
        assert_eq!(evidence["facility"], "hook");
        assert_eq!(evidence["path"], hook.to_str().unwrap());
        fs::remove_file(hook).unwrap();

        let elsewhere = target.dir.join("hooks");
        target.executable(elsewhere.join("post-index-change"), &touch(&target));
        target.git(&["config", "core.hooksPath", elsewhere.to_str().unwrap()]);
        assert_eq!(target.private(QUERY, json!({})).facility(), "hook");
        target.git(&["config", "--unset", "core.hooksPath"]);

        target.git(&["config", "hook.mine.event", "post-index-change"]);
        assert_eq!(
            target.private(QUERY, json!({})).facility(),
            "hook.mine.event"
        );
        nothing_ran(&target);
    }

    #[test]
    fn hooks_the_querys_git_never_fires_are_switched_off() {
        let target = fixture();
        for hook in ["pre-commit", "post-checkout", "reference-transaction"] {
            target.executable(format!(".git/hooks/{hook}"), &touch(&target));
        }
        target.git(&["config", "hook.mine.event", "pre-commit"]);
        unchanged(&target);
    }

    #[test]
    fn an_fsmonitor_program_is_refused() {
        let mut target = fixture();
        let program = target.executable(target.dir.join("fsmonitor"), &touch(&target));
        let program = program.to_str().unwrap();
        let refused = |target: &Target| {
            let (_, _, evidence) = target.private(QUERY, json!({})).refusal();
            assert_eq!(evidence["facility"], "fsmonitor");
            assert_eq!(evidence["program"], program);
            nothing_ran(target);
        };
        target.git(&["config", "core.fsmonitor", program]);
        refused(&target);
        target.git(&["config", "--unset", "core.fsmonitor"]);
        target.set("GIT_TEST_FSMONITOR", program);
        refused(&target);
        target.set("GIT_TEST_FSMONITOR", "");
        let operator = target.write(
            target.dir.join("operator"),
            format!("[core]\nfsmonitor = {program}\n"),
        );
        target.set("GIT_CONFIG_GLOBAL", operator.to_str().unwrap());
        refused(&target);
    }

    /// Put a Git first on PATH that names another release.
    fn reports(target: &mut Target, release: &str) {
        let git = real("git");
        let body = format!(
            "[ \"$1\" = version ] && echo 'git version {release}' && exit\nexec '{git}' \"$@\""
        );
        let folder = target.dir.join("bin");
        target.executable(folder.join("git"), &body);
        target.path_first(&folder);
    }

    #[test]
    fn a_boolean_fsmonitor_is_refused_under_a_git_before_2_36() {
        for (release, value) in [
            ("2.35.8", Some("true")),
            ("2.35.1", Some("false")),
            ("2.35.1.windows.2", Some("yes")),
            ("unknown", Some("true")),
            ("2.35.8", None),
        ] {
            let mut target = fixture();
            let line = value.map_or(String::new(), |value| format!(" = {value}"));
            let config = fs::read_to_string(target.root.join(".git/config")).unwrap();
            target.write(
                ".git/config",
                format!("{config}[core]\n\tfsmonitor{line}\n"),
            );
            reports(&mut target, release);
            let (_, _, evidence) = target.private(QUERY, json!({})).refusal();
            assert_eq!(evidence["facility"], "fsmonitor");
            assert_eq!(
                (&evidence["program"], &evidence["git_release"]),
                (&json!(value), &json!(release))
            );
        }
    }

    #[test]
    fn an_empty_fsmonitor_or_a_git_from_2_36_leaves_the_answer_workflows() {
        for (release, value) in [("2.35.8", ""), ("2.36.0", "true"), ("2.36.0", "false")] {
            let mut target = fixture();
            let expected = in_target(&target);
            target.git(&["config", "core.fsmonitor", value]);
            reports(&mut target, release);
            assert_eq!(target.private(QUERY, json!({})).stdout(), expected);
        }
    }

    #[test]
    fn no_diff_driver_runs() {
        let target = fixture();
        target.write(".gitattributes", "* diff=low\n");
        target.git(&["config", "diff.low.textconv", &touch(&target)]);
        target.git(&["config", "diff.external", &touch(&target)]);
        target.write("f.dat", "changed\n");
        unchanged(&target);
    }

    #[test]
    fn a_hook_command_in_the_targets_own_configuration_is_refused() {
        for included in [false, true] {
            let target = fixture();
            if included {
                let file = target.dir.join("included");
                fs::write(&file, "[hook \"planted\"]\n\tcommand = x\n").unwrap();
                target.git(&["config", "include.path", file.to_str().unwrap()]);
            } else {
                target.git(&["config", "hook.planted.command", "x"]);
            }
            let (_, _, evidence) = target.private(QUERY, json!({})).refusal();
            assert_eq!(evidence["facility"], "hook.planted.command");
            assert_eq!(evidence["scope"], "local");
        }
    }

    #[test]
    fn a_populated_submodule_is_refused() {
        let target = fixture();
        target.git(&["init", "-q", "vendor/sub"]);
        target.git(&[
            "-C",
            "vendor/sub",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "seed",
        ]);
        target.git(&["-c", "advice.addEmbeddedRepo=false", "add", "vendor/sub"]);
        let (_, _, evidence) = target.private(QUERY, json!({})).refusal();
        assert_eq!(
            (&evidence["facility"], &evidence["path"]),
            (&json!("submodule"), &json!("vendor/sub"))
        );
    }

    #[test]
    fn a_setting_git_does_not_apply_is_refused() {
        let mut target = fixture();
        target.set("GIT_CONFIG_PARAMETERS", "'core.hooksPath'='/elsewhere'");
        let answer = target.private(QUERY, json!({}));
        assert_eq!(answer.facility(), "core.hookspath");
        assert!(answer.refusal().1.contains("Git 2.31 or later"));
        target.set("GIT_CONFIG_PARAMETERS", "");
        target.set("GIT_CONFIG_COUNT", "many");
        assert_eq!(
            target.private(QUERY, json!({})).facility(),
            "GIT_CONFIG_COUNT"
        );
    }

    #[test]
    fn an_index_that_is_not_a_regular_file_is_refused_without_waiting() {
        let target = fixture();
        let index = target.root.join(".git/index");
        fs::remove_file(&index).unwrap();
        assert!(Command::new("mkfifo")
            .arg(&index)
            .status()
            .unwrap()
            .success());
        let start = Instant::now();
        assert_eq!(target.private(QUERY, json!({})).facility(), "index");
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_configuration_git_cannot_read_is_refused() {
        let target = fixture();
        target.write(".git/config", "[broken\n");
        assert_eq!(target.private(QUERY, json!({})).facility(), "git");
    }

    #[test]
    fn the_querys_git_environment() {
        let mut target = fixture();
        target.set("GIT_CONFIG_COUNT", "1");
        target.set("GIT_CONFIG_KEY_0", "user.name");
        target.set("GIT_CONFIG_VALUE_0", "kept");
        let script = "import os
for name in ('GIT_INDEX_FILE', 'GIT_ALLOW_PROTOCOL', 'GIT_CONFIG_COUNT', 'GIT_CONFIG_VALUE_0', 'GIT_CONFIG_KEY_1'):
    print(os.environ[name].split('/')[-1])";
        let shown = target.private(script, json!({})).stdout();
        assert_eq!(
            shown.lines().collect::<Vec<_>>(),
            ["index", "", "8", "kept", "core.hookspath"]
        );
    }
}

mod real_index {
    use super::*;

    const REPORT: &str = "import json, os\nprint(json.dumps(dict(os.environ)))";

    fn environment(target: &Target, options: Json) -> Json {
        serde_json::from_str(&target.private(REPORT, options).stdout()).unwrap()
    }

    fn settings(env: &Json) -> Vec<(String, String)> {
        let of = |name: String| env[name].as_str().unwrap().to_owned();
        let count: usize = of("GIT_CONFIG_COUNT".into()).parse().unwrap();
        (0..count)
            .map(|i| {
                (
                    of(format!("GIT_CONFIG_KEY_{i}")),
                    of(format!("GIT_CONFIG_VALUE_{i}")),
                )
            })
            .collect()
    }

    #[test]
    fn without_the_keyword_the_index_is_a_private_copy_and_no_commit_hook_is_named() {
        let env = environment(&fixture(), json!({}));
        assert!(env["GIT_INDEX_FILE"].as_str().unwrap().ends_with("/index"));
        assert!(!settings(&env)
            .iter()
            .any(|(key, _)| key.starts_with("hook.")));
    }

    #[test]
    fn with_the_keyword_the_targets_own_index_is_used_and_an_inherited_one_is_dropped() {
        let mut target = fixture();
        target.set("GIT_INDEX_FILE", "/none");
        let env = environment(&target, json!({"real_index": true}));
        assert_eq!(env.get("GIT_INDEX_FILE"), None);
    }

    #[test]
    fn with_the_keyword_every_commit_hook_event_is_switched_off_at_command_scope() {
        let env = environment(&fixture(), json!({"real_index": true}));
        let named = settings(&env);
        for event in [
            "pre-commit",
            "prepare-commit-msg",
            "commit-msg",
            "post-commit",
            "post-index-change",
            "reference-transaction",
        ] {
            assert!(
                named.contains(&(format!("hook.{event}.enabled"), "false".to_owned())),
                "{event}"
            );
        }
        for (key, value) in [
            ("core.hookspath", "/dev/null"),
            ("commit.gpgsign", "false"),
            ("tag.gpgsign", "false"),
            ("gpg.program", "false"),
        ] {
            assert!(named.contains(&(key.to_owned(), value.to_owned())), "{key}");
        }
    }

    #[test]
    fn a_hook_setting_that_is_not_in_force_is_refused_as_not_isolated() {
        let mut target = fixture();
        target.set("GIT_CONFIG_PARAMETERS", "'hook.pre-commit.enabled'='true'");
        let answer = target.private(QUERY, json!({"real_index": true}));
        assert_eq!(answer.facility(), "hook.pre-commit.enabled");
    }

    #[test]
    fn the_pinned_isolation_still_applies_with_the_keyword() {
        let target = fixture();
        target.executable(".git/hooks/post-index-change", "true");
        let answer = target.private(QUERY, json!({"real_index": true}));
        assert_eq!(answer.facility(), "hook");
    }

    #[test]
    fn a_commit_runs_no_program_of_the_target() {
        let target = fixture();
        for hook in [
            "pre-commit",
            "commit-msg",
            "post-commit",
            "reference-transaction",
        ] {
            target.executable(format!(".git/hooks/{hook}"), &touch(&target));
        }
        let signer = target.executable(target.dir.join("signer"), &touch(&target));
        target.git(&["config", "commit.gpgsign", "true"]);
        target.git(&["config", "gpg.program", signer.to_str().unwrap()]);
        let argv = [
            "git",
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@example.invalid",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "made",
        ];
        target.in_place(&argv, json!({})).stdout();
        nothing_ran(&target);
    }
}

mod runner_failure {
    use super::*;

    #[test]
    fn the_private_directory_is_removed_after_success_failure_and_timeout() {
        // `call` looks after every one of them.
        let target = fixture();
        assert_eq!(target.private("print(1)", json!({})).stdout(), "1\n");
        assert_eq!(
            target.private("raise SystemExit(3)", json!({})).json()["returncode"],
            3
        );
        let locked = "import os\nhere = os.path.dirname(__file__)\nos.mkdir(here + '/x')\nos.chmod(here + '/x', 0)\nos.chmod(here, 0)";
        assert_eq!(target.private(locked, json!({})).stdout(), "");
        let slow = target.private("import time\ntime.sleep(60)", json!({"timeout": 2}));
        assert_eq!(slow.reason(), "query_timeout");
    }

    #[test]
    fn a_failed_private_copy_executes_nothing() {
        let target = fixture();
        let long = format!("scripts/{}.py", "x".repeat(300));
        let script = format!("open({:?}, 'w')", target.dir.join("ran"));
        let (_, _, evidence) = target
            .private_set(json!({"scripts/a.py": script, long.clone(): ""}), json!({}))
            .refusal();
        assert_eq!(evidence["reason"], "query_private_copy_failed");
        assert_eq!(
            evidence["action"],
            format!("write the private copy of {long}")
        );
        nothing_ran(&target);
    }

    /// The script locks the folder of the private directories, so the removal fails.
    fn locking(target: &Target, more: &str, options: Json) -> Json {
        let script = format!("import os, time\nos.chmod(os.environ['TMPDIR'], 0o500)\n{more}");
        let args = json!(["run_in_private_copy", target.text(), {"scripts/a.py": script}, "scripts/a.py", []]);
        let output = target
            .start("contract.call", args, options)
            .wait_with_output()
            .unwrap();
        let (_, _, evidence) = Answer::of(&output).refusal();
        evidence
    }

    #[test]
    fn a_failed_removal_discards_the_answer() {
        let evidence = locking(&fixture(), "print(1)", json!({}));
        assert_eq!(evidence["reason"], "query_private_copy_failed");
        assert_eq!(evidence["action"], "remove the private directory");
    }

    #[test]
    fn a_failed_removal_after_a_failure_keeps_the_first_failure() {
        let evidence = locking(&fixture(), "time.sleep(60)", json!({"timeout": 3}));
        assert_eq!(evidence["reason"], "query_timeout");
        let removal = evidence["private_dir_removal_error"].as_str().unwrap();
        assert!(
            removal.starts_with("[Errno 13] Permission denied"),
            "{removal}"
        );
    }

    #[test]
    fn a_child_that_ignores_sigterm_ends_at_the_timeout() {
        let target = fixture();
        let start = Instant::now();
        let script = "import signal, time\nsignal.signal(signal.SIGTERM, signal.SIG_IGN)\nsignal.signal(signal.SIGINT, signal.SIG_IGN)\ntime.sleep(60)";
        assert_eq!(
            target.private(script, json!({"timeout": 2})).reason(),
            "query_timeout"
        );
        assert!(start.elapsed() < Duration::from_secs(20));
    }

    #[test]
    fn a_grandchild_that_keeps_the_pipes_open_does_not_hold_the_run() {
        let target = fixture();
        let start = Instant::now();
        let script = "import subprocess\nprint(subprocess.Popen(['sleep', '40'], start_new_session=True).pid, flush=True)";
        let (_, _, evidence) = target.private(script, json!({"timeout": 3})).refusal();
        assert!(start.elapsed() < Duration::from_secs(25));
        assert_eq!(evidence["reason"], "query_timeout");
        let pid = evidence["stdout_tail"].as_str().unwrap().trim();
        assert!(Command::new("kill")
            .args(["-9", pid])
            .status()
            .unwrap()
            .success());
    }

    #[test]
    fn output_that_never_ends_stops_at_the_timeout() {
        let target = fixture();
        let script =
            "import time\nwhile True:\n    print('x' * 999, flush=True)\n    time.sleep(0.001)";
        let (_, _, evidence) = target.private(script, json!({"timeout": 2})).refusal();
        assert_eq!(evidence["reason"], "query_timeout");
        assert_eq!(evidence["stdout_tail"].as_str().unwrap().len(), 4000);
    }

    #[test]
    fn a_ctrl_c_at_any_check_removes_the_private_directory() {
        let target = fixture();
        for run in [
            json!(["run_in_private_copy", target.text(), {"scripts/a.py": "print(1)"}, "scripts/a.py", []]),
            json!(["run_in_place", target.text(), ["bash", "-c", "echo 1"]]),
        ] {
            let mut interrupted = 0;
            for check in 1..200 {
                let answer = target.call(
                    "contract.call",
                    run.clone(),
                    json!({"interrupt_at": [check]}),
                );
                if !answer.is_interrupted() {
                    assert_eq!(answer.stdout(), "1\n");
                    break;
                }
                interrupted += 1;
            }
            // One before each program, at least.
            assert!((6..199).contains(&interrupted), "{interrupted}");
        }
    }

    /// Send a real SIGINT to the shim, and only to it, once the run has started.
    #[test]
    fn a_ctrl_c_ends_a_run_in_place_with_everything_it_started() {
        let target = fixture();
        let pids = target.dir.join("pids");
        let script = format!(
            "trap '' INT TERM; sleep 50 & echo $$ $! > '{0}.new'; mv '{0}.new' '{0}'; wait",
            pids.display()
        );
        let args = json!(["run_in_place", target.text(), ["bash", "-c", script]]);
        let child = target.start("contract.call", args, json!({"interrupt_at": "signal"}));
        let start = Instant::now();
        while !pids.exists() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the run did not start"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let shim = child.id().to_string();
        assert!(Command::new("kill")
            .args(["-INT", &shim])
            .status()
            .unwrap()
            .success());
        let answer = Answer::of(&child.wait_with_output().unwrap());
        assert!(answer.is_interrupted(), "{answer:?}");
        assert!(start.elapsed() < Duration::from_secs(40));
        assert_eq!(target.left_behind(), Vec::<String>::new());
        ended(&fs::read_to_string(pids).unwrap());
    }

    #[test]
    fn an_id_subprocess_cannot_pass_is_a_query_error() {
        let target = fixture();
        let args = json!(["run_in_private_copy", target.text(), {"scripts/a.py": ""}, "scripts/a.py", ["a\0b"]]);
        let (_, message, evidence) = target.call("contract.call", args, json!({})).refusal();
        assert_eq!(evidence["reason"], "query_launch_failed");
        assert!(
            message.ends_with("could not be started: embedded null byte"),
            "{message}"
        );
    }

    #[test]
    fn a_launch_failure_is_a_query_error() {
        let answer = fixture().in_place(&["no-such-program"], json!({}));
        let (class, message, evidence) = answer.refusal();
        assert_eq!(
            (class.as_str(), &evidence["reason"]),
            ("WorkflowQueryError", &json!("query_launch_failed"))
        );
        assert!(
            message.ends_with("[Errno 2] No such file or directory: 'no-such-program'"),
            "{message}"
        );
    }
}

/// Every process of `pids` ends in a moment.
fn ended(pids: &str) {
    let start = Instant::now();
    assert!(!pids.trim().is_empty());
    while pids.split_whitespace().any(runs) {
        assert!(start.elapsed() < Duration::from_secs(5), "{pids} still run");
        std::thread::sleep(Duration::from_millis(20));
    }
}

mod run_in_place {
    use super::*;

    const PROBE: &str = "import json, os, sys\nprint(json.dumps({'path': sys.path, 'cwd': os.getcwd(), 'prefix': sys.pycache_prefix, 'flags': [sys.flags.safe_path, sys.flags.no_user_site, sys.flags.dont_write_bytecode]}))\n";

    /// A target full of modules that end a program that loads them.
    fn planted() -> Target {
        let target = fixture();
        for folder in ["", "scripts/"] {
            for module in ["json", "sitecustomize", "secrets"] {
                target.write(
                    format!("{folder}{module}.py"),
                    "raise SystemExit('planted')",
                );
            }
        }
        target
    }

    fn probe(target: &Target, script: &str) -> Json {
        let shown = target.in_place(&["bash", "-c", script], json!({})).stdout();
        let seen: Json = serde_json::from_str(&shown).unwrap();
        let tmp = target.tmp().join("x");
        let tmp = tmp.to_str().unwrap().trim_end_matches('x');
        assert!(seen["prefix"].as_str().unwrap().starts_with(tmp), "{seen}");
        assert_eq!(seen["flags"], json!([true, 1, 1]));
        for entry in seen["path"].as_array().unwrap() {
            assert!(entry != "" && entry != target.text(), "{seen}");
        }
        seen
    }

    #[test]
    fn a_plain_heredoc_start_has_only_the_pins() {
        let mut target = planted();
        target.set("PYTHONPATH", target.text().to_owned());
        target.set("PYTHONHOME", "/none");
        target.set("PYTHONINSPECT", "1");
        let seen = probe(&target, &format!("python3 - <<'PY'\n{PROBE}PY\n"));
        assert_eq!(seen["cwd"], target.text());
    }

    #[test]
    fn the_generators_prefixed_start_has_scripts_and_the_private_directory_and_no_empty_entry() {
        let target = planted();
        fs::remove_file(target.root.join("scripts/sitecustomize.py")).unwrap();
        fs::remove_file(target.root.join("scripts/json.py")).unwrap();
        let scripts = target.root.join("scripts");
        let script = format!(
            "PYTHONPATH=\"{}:${{PYTHONPATH:-}}\" python3 - <<'PY'\n{PROBE}PY\n",
            scripts.display()
        );
        let seen = probe(&target, &script);
        assert_eq!(seen["path"][0], scripts.to_str().unwrap());
        assert!(seen["path"][1].as_str().unwrap().ends_with("/pypath"));
    }

    #[test]
    fn a_script_path_start_and_a_dash_c_start_see_neither_the_root_nor_scripts() {
        let target = planted();
        let probe_file = target.write("scripts/probe.py", PROBE);
        let seen = probe(&target, &format!("python3 '{}'", probe_file.display()));
        let scripts = json!(target.root.join("scripts"));
        assert!(!seen["path"].as_array().unwrap().contains(&scripts));
        probe(&target, "python3 -c \"$(cat scripts/probe.py)\"");
    }

    #[test]
    fn a_script_imports_the_one_beside_it_from_the_folder_that_the_caller_checked() {
        let target = fixture();
        target.write("scripts/beside.py", "VALUE = 'found'");
        let start = target.write(
            "scripts/start.py",
            "import json, os, sys, beside\nprint(json.dumps([beside.VALUE, '' in sys.path, os.environ['PYTHONPATH']]))",
        );
        let argv = ["python3", start.to_str().unwrap()];
        let alone = target.in_place(&argv, json!({}));
        assert!(
            format!("{alone:?}").contains("No module named 'beside'"),
            "{alone:?}"
        );
        let scripts = target.root.join("scripts");
        let shown = target
            .in_place(&argv, json!({ "module_dir": scripts }))
            .stdout();
        let shown: Json = serde_json::from_str(&shown).unwrap();
        assert_eq!(shown, json!(["found", false, scripts]));
        assert!(!scripts.join("__pycache__").exists());
    }

    #[test]
    fn a_repository_whose_path_holds_a_colon_is_refused_before_anything_starts() {
        let target = fixture();
        let root = target.dir.join("a:b");
        fs::create_dir(&root).unwrap();
        let args = json!(["run_in_place", root, ["bash", "-c", "touch started"]]);
        let answer = target.call(
            "contract.call",
            args,
            json!({ "module_dir": root.join("scripts") }),
        );
        let shown = format!("{answer:?}");
        assert!(shown.contains("query_root_unusable"), "{shown}");
        assert!(
            shown.contains("move the repository to a path without it"),
            "{shown}"
        );
        assert!(!root.join("started").exists());
    }

    #[test]
    fn the_run_is_in_the_target_and_nothing_is_written_to_its_bytecode_cache() {
        let target = fixture();
        target.write("scripts/mod.py", "X = 1");
        target
            .in_place(
                &["bash", "-c", "PYTHONPATH=scripts python3 -c 'import mod'"],
                json!({}),
            )
            .stdout();
        assert!(!target.root.join("scripts/__pycache__").exists());
    }

    /// Python runs its own interpreter whatever PATH says (D-032 is the difference).
    #[test]
    fn a_python3_of_the_target_on_the_operators_path_is_not_the_one_run() {
        let mut target = fixture();
        let hostile = target.executable("hostile/python3", &touch(&target));
        let link = target.dir.join("link");
        symlink(hostile.parent().unwrap(), &link).unwrap();
        let one = target.dir.join("one");
        fs::create_dir(&one).unwrap();
        symlink(&hostile, one.join("python3")).unwrap();
        for folder in [
            hostile.parent().unwrap().to_owned(),
            link,
            one,
            "hostile".into(),
            "".into(),
        ] {
            target.path_first(&folder);
            let answer = target.in_place(&["bash", "-c", "python3 -c 'print(1)'"], json!({}));
            assert_eq!(answer.stdout(), "1\n");
            nothing_ran(&target);
        }
    }

    #[test]
    fn a_missing_or_old_python3_is_refused_before_anything_runs() {
        let mut target = fixture();
        let folder = target.dir.join("bin");
        fs::create_dir(&folder).unwrap();
        target.set("PATH", folder.to_str().unwrap());
        let refused = |target: &Target| {
            let args = json!([
                "run_in_place",
                target.text(),
                ["/bin/sh", "-c", touch(target)]
            ]);
            let (_, message, evidence) = target.call("contract.call", args, json!({})).refusal();
            assert_eq!(evidence["reason"], "query_python_unavailable");
            nothing_ran(target);
            message
        };
        assert!(refused(&target).contains("PATH has no python3"));
        target.executable(folder.join("python3"), "echo 3 11");
        assert!(refused(&target).contains("is Python 3.11; Python 3.12 or later is required"));
        target.executable(folder.join("python3"), "exit 1");
        assert!(refused(&target).contains("gave no version"));
    }

    #[test]
    fn a_timeout_ends_the_whole_process_group() {
        let target = fixture();
        let script = "trap '' TERM; sleep 40 & echo $$ $!; wait";
        let start = Instant::now();
        let (_, _, evidence) = target
            .in_place(&["bash", "-c", script], json!({"timeout": 2}))
            .refusal();
        assert!(start.elapsed() < Duration::from_secs(20));
        assert_eq!(evidence["reason"], "query_timeout");
        ended(evidence["stdout_tail"].as_str().unwrap());
    }

    #[test]
    fn the_environment_mapping_has_only_the_pins_and_the_private_path() {
        let given = [
            ("PYTHONPATH", "x"),
            ("PYTHONINSPECT", "1"),
            ("BASH_ENV", "b"),
            ("ENV", "e"),
            ("PATH", "/usr/bin"),
            ("HOME", "/h"),
            ("BASH_FUNC_python3%%", "() { echo x; }"),
            ("SHELLOPTS", "xtrace"),
            ("BASHOPTS", "extdebug"),
        ];
        let given = given
            .map(|(name, value)| (name.into(), value.into()))
            .into_iter()
            .collect();
        let env = interpreter_environment(given, Path::new("/priv"));
        let shown: Vec<String> = env
            .iter()
            .map(|(name, value)| format!("{}={}", name.to_str().unwrap(), value.to_str().unwrap()))
            .collect();
        assert_eq!(
            shown,
            [
                "HOME=/h",
                "PATH=/priv/bin:/usr/bin",
                "PYTHONDONTWRITEBYTECODE=1",
                "PYTHONNOUSERSITE=1",
                "PYTHONPATH=/priv/pypath",
                "PYTHONPYCACHEPREFIX=/priv/pycache",
                "PYTHONSAFEPATH=1",
            ]
        );
        let env = interpreter_environment(Default::default(), Path::new("/priv"));
        assert_eq!(env[std::ffi::OsStr::new("PATH")], "/priv/bin");
    }

    #[test]
    fn exported_bash_functions_and_shell_options_are_dropped() {
        let mut target = fixture();
        target.set("BASH_FUNC_python3%%", "() { echo function; }");
        target.set("SHELLOPTS", "xtrace");
        let answer = target.in_place(&["bash", "-c", "python3 -c 'print(1)'"], json!({}));
        assert_eq!(answer.json()["stderr"], "");
        assert_eq!(answer.stdout(), "1\n");
    }

    #[test]
    fn the_ownership_tag_is_added_to_the_inherited_ones() {
        let mut target = fixture();
        let show = [
            "bash",
            "-c",
            "printf %s \"${WORKFLOW_CONTROLLER_OWNERSHIP-unset}\"",
        ];
        assert_eq!(target.in_place(&show, json!({})).stdout(), "unset");
        assert_eq!(
            target
                .in_place(&show, json!({"ownership_tag": "b"}))
                .stdout(),
            "b"
        );
        target.set(OWNERSHIP_VAR, "a");
        assert_eq!(
            target
                .in_place(&show, json!({"ownership_tag": "b"}))
                .stdout(),
            "a:b"
        );
    }
}

mod native_executable_handoff {
    use super::*;

    const SHOW: &str = "import os, stat
path = os.environ.get('WORKFLOW_PRIVATE_EXECUTABLE', 'unset')
copy = os.path.join(os.path.dirname(os.path.abspath(__file__)), 'workflow')
print(path == copy, path, oct(os.stat(copy).st_mode & 0o777) if os.path.exists(copy) else '')";

    fn show(target: &Target, native: bool, handoff: bool) -> String {
        let mut sources = json!({ PROTOCOL: SHOW });
        let args =
            |sources: &Json| json!(["run_in_private_copy", target.text(), sources, PROTOCOL, []]);
        if native {
            sources[NATIVE] = json!("#!/bin/sh\necho native\n");
        }
        target
            .call(
                "contract.call",
                args(&sources),
                json!({"executable_handoff": handoff}),
            )
            .stdout()
    }

    #[test]
    fn the_copy_is_mode_0700_with_the_exact_bytes_and_the_variable_names_it() {
        let shown = show(&fixture(), true, true);
        assert!(
            shown.starts_with("True /") && shown.ends_with(" 0o700\n"),
            "{shown}"
        );
    }

    #[test]
    fn no_variable_without_the_executable_or_without_the_handoff() {
        let mut target = fixture();
        for _ in 0..2 {
            assert_eq!(show(&target, false, true), "False unset \n");
            assert_eq!(show(&target, true, false), "False unset 0o700\n");
            assert_eq!(show(&target, false, false), "False unset \n");
            // The second time: an inherited value is removed.
            target.set(HANDOFF, "/inherited/workflow");
        }
        assert!(show(&target, true, true).starts_with("True "));
    }

    #[test]
    fn run_in_place_removes_an_inherited_value_and_sets_the_passed_path() {
        let mut target = fixture();
        let script = [
            "bash",
            "-c",
            "printf %s \"${WORKFLOW_PRIVATE_EXECUTABLE-unset}\"",
        ];
        for _ in 0..2 {
            assert_eq!(target.in_place(&script, json!({})).stdout(), "unset");
            let passed = json!({"executable_path": "/checked/workflow"});
            assert_eq!(
                target.in_place(&script, passed).stdout(),
                "/checked/workflow"
            );
            target.set(HANDOFF, "/inherited/workflow");
        }
    }

    /// In a mount namespace, where the folder of the private directories is `noexec`.
    #[test]
    fn a_noexec_directory_is_refused_before_the_child_starts() {
        let target = fixture();
        let mount = "mount -t tmpfs -o noexec,mode=0700 none \"$TMPDIR\"";
        let made = namespace::unshare(&["--mount"], "mount -t tmpfs none /tmp");
        let made =
            made.expect("no mount namespace can be made here; this test must not pass without");
        let unshare = |script: &str| {
            let mut command = target.command(made[0]);
            command.args(&made[1..]).arg("env");
            // `sudo` passes no variable on, and has a search path of its own.
            command.arg(format!("PATH={}", std::env::var("PATH").unwrap()));
            let kept: Vec<OsString> = command
                .get_envs()
                .filter_map(|(name, value)| {
                    Some([name, "=".as_ref(), value?].into_iter().collect())
                })
                .collect();
            command.args(kept).args(["sh", "-c", script]);
            command
        };
        let run = |native: bool, handoff: bool| {
            let mut sources = json!({ PROTOCOL: "print(1)" });
            if native {
                sources[NATIVE] = json!("x");
            }
            let request = json!({"op": "contract.call", "kwargs": {"executable_handoff": handoff},
                "args": ["run_in_private_copy", target.text(), sources, PROTOCOL, []]});
            let request_file = target.write(target.dir.join("request"), request.to_string());
            let script = format!(
                "{mount} && '{}' < '{}' && ls \"$TMPDIR\"",
                target_repo::SHIM,
                request_file.display()
            );
            Answer::of(&unshare(&script).output().unwrap())
        };
        let (_, message, evidence) = run(true, true).refusal();
        assert_eq!(evidence["reason"], "query_private_dir_noexec");
        assert!(
            message.contains("point TMPDIR at an executable filesystem"),
            "{message}"
        );
        assert_eq!(run(true, false).stdout(), "1\n");
        assert_eq!(run(false, true).stdout(), "1\n");
    }
}
