//! The Rust form of `HostRerunTest` of `tests/test_functional_review.py`, under the Python names. The
//! clone is a real one of a scratch repository. The last tests run harmless commands in a real PID
//! namespace, where the host has one.

mod namespace;
mod scratch_repo;

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use scratch_repo::{git, Folder};
use workflow_controller::errors::{ControllerError, ErrorKind};
use workflow_controller::functional_review as fr;
use workflow_controller::functional_review::{HostCommand, Ran, RerunReport, ReviewError};
use workflow_controller::value::Value;
use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::py_realpath;
use workflow_platform::process::{self, Input, Interrupts};

const JOB: &str = "job-123";
const OWNER: &str = "OWN_VAR";
const CHECKLIST: &str = "# Active\n\n## Functional review checklist\n\n**A. one.** x\n";

fn fenced(lines: &[&str], kind: &str, fence: &str, indent: &str) -> String {
    let close = &fence[..1].repeat(fence.len());
    let mut all = vec![format!("{indent}{fence}{kind}")];
    all.extend(lines.iter().map(|line| format!("{indent}{line}")));
    all.push(format!("{indent}{close}"));
    all.join("\n")
}

fn block(lines: &[&str]) -> String {
    fenced(lines, "host-rerun", "```", "")
}

fn flow(text: &str, n: u32) -> fr::Flow {
    fr::Flow {
        flow_id: format!("flow-{n}"),
        label: n.to_string(),
        text: text.to_owned(),
    }
}

fn entry(n: u32, status: &str, reason: Option<&str>) -> fr::Entry {
    fr::Entry {
        flow_id: format!("flow-{n}"),
        status: status.to_owned(),
        summary: "tester said".to_owned(),
        reason: reason.map(str::to_owned),
        log_path: format!("/logs/flow-{n}.log").into(),
        log_digest: "0".repeat(64),
        log_content: None,
        rerun: None,
    }
}

fn limited(n: u32) -> fr::Entry {
    entry(n, "failed", Some("environment"))
}

#[derive(Clone, Debug)]
struct Call {
    argv: Vec<OsString>,
    cwd: PathBuf,
    env: BTreeMap<OsString, OsString>,
    stdin: Option<String>,
}

impl Call {
    /// The token of the script, which is all of its input.
    fn nonce(&self) -> Option<&str> {
        let nonce = self.stdin.as_deref()?.strip_suffix('\n')?;
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        (nonce.len() == 32 && nonce.bytes().all(hex)).then_some(nonce)
    }

    fn script(&self) -> &str {
        self.argv.last().unwrap().to_str().unwrap()
    }
}

/// What a scripted program does besides the answer of `FakeRun`.
type Change<'a> = Box<dyn Fn(&Call, &mut Ran) -> fr::Result<()> + 'a>;

/// A stand-in for the caller's runner: it keeps each call, and prints the script's own marker with the
/// status that it answers, as a real shell would.
struct FakeRun<'a> {
    calls: RefCell<Vec<Call>>,
    change: Change<'a>,
}

impl<'a> FakeRun<'a> {
    fn new() -> Self {
        Self::changed(|_, _| Ok(()))
    }

    fn changed(change: impl Fn(&Call, &mut Ran) -> fr::Result<()> + 'a) -> Self {
        FakeRun {
            calls: RefCell::default(),
            change: Box::new(change),
        }
    }

    /// Scripts that hold `text` end with 1.
    fn failing(text: &'static str) -> Self {
        Self::changed(move |call, ran| {
            if call.script().contains(text) {
                *ran = said(call, 1);
            }
            Ok(())
        })
    }

    fn run(&self, command: &HostCommand) -> fr::Result<Ran> {
        let call = Call {
            argv: command.argv.to_vec(),
            cwd: command.cwd.to_owned(),
            env: command.env.clone(),
            stdin: command.stdin.map(str::to_owned),
        };
        self.calls.borrow_mut().push(call.clone());
        let mut ran = said(&call, 0);
        (self.change)(&call, &mut ran)?;
        Ok(ran)
    }

    fn nonces(&self) -> Vec<String> {
        let calls = self.calls.borrow();
        let nonces = calls.iter().filter_map(Call::nonce);
        nonces.map(str::to_owned).collect()
    }

    /// The scripts of the commands, without the start that each has.
    fn scripts(&self) -> Vec<String> {
        let calls = self.calls.borrow();
        let scripts = calls.iter().map(Call::script);
        scripts
            .filter(|script| *script != "true")
            .map(|script| {
                script
                    .strip_prefix(fr::HOST_SCRIPT_START)
                    .unwrap()
                    .to_owned()
            })
            .collect()
    }

    fn untouched(&self) -> bool {
        self.calls.borrow().is_empty()
    }
}

fn said(call: &Call, status: i64) -> Ran {
    let mark = call.nonce().map(|nonce| format!("\n{nonce}:{status}\n"));
    Ran {
        exit_code: Some(status),
        timed_out: false,
        stdout: format!("out\n{}", mark.unwrap_or_default()).into_bytes(),
        stderr: Vec::new(),
    }
}

/// Runs the script in a real `/bin/sh`, without the launcher.
fn real_sh(call: &Call, ran: &mut Ran) -> fr::Result<()> {
    if call.script() == "true" {
        return Ok(());
    }
    use std::os::unix::process::ExitStatusExt;
    let mut shell = Command::new("/bin/sh");
    shell.args(["-c", call.script()]).current_dir(&call.cwd);
    shell.stdin(Stdio::piped()).stdout(Stdio::piped());
    shell.stderr(Stdio::piped()).env_clear().envs(&call.env);
    let mut shell = shell.spawn().unwrap();
    let mut input = shell.stdin.take().unwrap();
    let given = call.stdin.as_deref().unwrap_or_default();
    input.write_all(given.as_bytes()).unwrap();
    drop(input);
    let done = shell.wait_with_output().unwrap();
    let signal = done.status.signal().map(|signal| -signal);
    *ran = Ran {
        exit_code: done.status.code().or(signal).map(i64::from),
        timed_out: false,
        stdout: done.stdout,
        stderr: done.stderr,
    };
    Ok(())
}

struct Fixture {
    dir: Folder,
    candidate: fr::Candidate,
    head: RefCell<String>,
}

type Answer = (Vec<fr::Entry>, RerunReport);

impl Fixture {
    fn new() -> Self {
        let dir = Folder::new();
        dir.write("repo/docs/ACTIVE_MILESTONE.md", CHECKLIST);
        dir.write("repo/a.txt", "hello\n");
        let repo = dir.path().join("repo");
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        fs::create_dir(dir.path().join("runtime")).unwrap();
        let candidate = fr::capture_candidate(&repo, "HEAD", None, &Interrupts::never()).unwrap();
        Fixture {
            dir,
            candidate,
            head: RefCell::new("h".to_owned()),
        }
    }

    fn runtime(&self) -> PathBuf {
        self.dir.path().join("runtime")
    }

    fn base(&self) -> PathBuf {
        self.runtime().join("host-rerun").join(JOB)
    }

    fn try_with(
        &self,
        (flows, entries): (&[fr::Flow], &[fr::Entry]),
        run: fr::RunOnHost,
        setup: Option<&[&str]>,
        timeout_seconds: u64,
        tag: &str,
    ) -> fr::Result<Answer> {
        let snapshot = |_: &Path, _: &[PathBuf]| {
            Ok(fr::Snapshot {
                head: self.head.borrow().clone(),
                ..fr::Snapshot::default()
            })
        };
        let setup: Option<Vec<String>> =
            setup.map(|lines| lines.iter().map(|line| (*line).to_owned()).collect());
        let plan = fr::HostRerun {
            setup: setup.as_deref(),
            runtime_root: &self.runtime(),
            job_id: JOB,
            timeout_seconds,
            run,
            snapshot: &snapshot,
            ownership: (OWNER, tag),
        };
        let never = Interrupts::never();
        fr::host_rerun(&self.candidate, flows, entries, &plan, &never)
    }

    fn rerun_with(
        &self,
        flows: &[fr::Flow],
        entries: &[fr::Entry],
        run: &FakeRun,
        setup: Option<&[&str]>,
    ) -> Answer {
        let run = |command: &HostCommand| run.run(command);
        self.try_with((flows, entries), &run, setup, 600, "tag-1")
            .unwrap()
    }

    /// Runs one flow that failed for the environment.
    fn rerun(&self, text: &str, run: &FakeRun) -> (fr::Entry, RerunReport) {
        let (mut entries, report) =
            self.rerun_with(&[flow(text, 1)], &[limited(1)], run, Some(&[]));
        (entries.remove(0), report)
    }
}

fn is_limited(entry: &fr::Entry) -> bool {
    entry.status == "failed" && entry.reason.as_deref() == Some("environment")
}

fn reason(report: &RerunReport, index: usize) -> &str {
    let Some(Value::Str(reason)) = report.flows[index].get("reason") else {
        panic!("{report:?}")
    };
    assert_eq!(report.flows[index].get("rerun"), Some(&Value::Bool(false)));
    reason
}

#[test]
fn test_a_passing_command_replaces_the_failed_entry_with_a_host_pass_and_its_log_digest() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let (done, report) = f.rerun(&block(&["true; echo rc=$?"]), &run);
    assert_eq!((done.status.as_str(), &done.reason), ("passed", &None));
    assert_eq!(done.rerun.as_deref(), Some("host"));
    assert!(done.summary.starts_with("host rerun:"));
    let content = done.log_content.clone().unwrap();
    assert_eq!(done.log_digest, fr::sha256_bytes(&content));
    let log = f.base().join("logs/flow-1.host.log");
    assert_eq!(fs::read(&log).unwrap(), content);
    let shown = Value::Str(log.to_str().unwrap().to_owned());
    assert_eq!(report.flows[0].get("log"), Some(&shown));

    let text = String::from_utf8(content).unwrap();
    assert!(!text.contains(run.nonces()[0].as_str()), "{text}");
    let of = fr::Run {
        head: "h",
        checklist_blob: "b",
        job_id: JOB,
    };
    let evidence = fr::evidence_input(&done, of, "t", "1");
    let rerun = evidence.get("summary").and_then(|s| s.get("rerun"));
    assert_eq!(rerun, Some(&Value::Str("host".to_owned())));
    let digest = Value::Str(done.log_digest);
    assert_eq!(evidence.get("log_digest"), Some(&digest));
}

#[test]
fn test_the_judge_is_the_status_of_the_command_not_of_the_echo() {
    let (f, run) = (Fixture::new(), FakeRun::failing("false"));
    let (done, _) = f.rerun(&block(&["false; echo rc=$?"]), &run);
    assert!(is_limited(&done));
    assert!(done.summary.contains("exit 1"));
    assert!(run.scripts()[0].starts_with("false; __ft2=$?;"));
}

#[test]
fn test_a_flow_with_no_block_or_a_mid_command_echo_is_not_rerun_and_names_its_reason() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let flows = [
        flow("Look at it.", 1),
        flow(&block(&["a; echo rc=$?; b"]), 2),
    ];
    let entries = [limited(1), limited(2)];
    let (out, report) = f.rerun_with(&flows, &entries, &run, Some(&[]));
    assert_eq!(out, entries);
    assert!(run.untouched());
    assert_eq!(reason(&report, 0), fr::NO_BLOCK_REASON);
    assert_eq!(reason(&report, 1), "a command is not rerunnable");
}

#[test]
fn test_prose_never_runs_with_no_block_and_only_the_block_runs_when_one_is_added() {
    let f = Fixture::new();
    for text in [
        "Run `true`. Aside: a ` tick. Expected: Run `rm x` never.",
        "Run `true`. Use ``` carefully. Expected: Run `false` fails.",
        "Run `true`. a ` b **Expected:** Run `rm x`. Then ` c.",
        "Run `true`.\nExpected: exit 0\nRun `false`.",
        "Run `echo $(date)`, then `b` (see `$(x)` and (nested Run `c`)).",
        "Run `true`.\n  Run `false`.\n\t- Run `third`.",
        "| 1 | Run `true` | Expected: ok |\n| 2 | Run `false` | ok |",
        "Run `a.py`. Expected: `ok`.\n\n```\nRun `not-a-command`\n```",
    ] {
        let run = FakeRun::new();
        let (done, report) = f.rerun(text, &run);
        assert!(is_limited(&done), "{text}");
        assert!(run.untouched(), "{text}");
        assert_eq!(reason(&report, 0), fr::NO_BLOCK_REASON);
        let (done, _) = f.rerun(&format!("{text}\n\n{}", block(&["blockcmd"])), &run);
        assert_eq!(done.status, "passed", "{text}");
        let scripts = run.scripts();
        assert_eq!(scripts.len(), 1, "{text}");
        assert!(scripts[0].starts_with("blockcmd; __ft2=$?;"), "{text}");
    }
}

#[test]
fn test_a_flow_with_a_block_and_a_near_miss_runs_nothing() {
    let f = Fixture::new();
    for miss in [
        fenced(&["x"], "host-rerun", "~~~", ""),
        fenced(&["x"], "Host-Rerun", "```", ""),
        fenced(&["x"], "host-rerun extra", "```", ""),
        fenced(&["x"], "host-rerun", "```", "    "),
    ] {
        let run = FakeRun::new();
        let (done, _) = f.rerun(&format!("{}\n\n{miss}", block(&["good"])), &run);
        assert_eq!(done.status, "failed", "{miss}");
        assert!(run.untouched(), "{miss}");
    }
}

#[test]
fn test_a_foreign_fence_left_open_runs_nothing_and_a_fence_only_line_is_not_a_command() {
    let f = Fixture::new();
    let (one, two) = (block(&["true"]), block(&["false"]));
    for text in [
        format!("{one}\n\n```text\nnote\n\n{two}"),
        format!("{one}\n\n~~~text\nnote\n\n{two}"),
        format!("~~~text\nnote\n\n{two}"),
        format!(
            "{one}\n\n````text\nnote\n\n{}",
            fenced(&["false"], "host-rerun", "`````", "")
        ),
        fenced(&["true", "```"], "host-rerun", "````", ""),
    ] {
        let run = FakeRun::new();
        let (done, report) = f.rerun(&text, &run);
        assert_eq!(done.status, "failed", "{text}");
        assert!(run.untouched(), "{text}");
        assert_eq!(reason(&report, 0), fr::NO_BLOCK_REASON);
    }
}

#[test]
fn test_a_near_miss_in_one_flow_does_not_stop_the_other() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let good = block(&["good"]);
    let miss = format!("{good}\n{}", fenced(&["x"], "host-rerun", "~~~", ""));
    let flows = [flow(&good, 1), flow(&miss, 2)];
    let (out, _) = f.rerun_with(&flows, &[limited(1), limited(2)], &run, Some(&[]));
    assert_eq!((&*out[0].status, &*out[1].status), ("passed", "failed"));
}

#[test]
fn test_a_failing_later_line_keeps_the_flow_failed() {
    let (f, run) = (Fixture::new(), FakeRun::failing("false"));
    let (done, _) = f.rerun(&block(&["true", "false", "true"]), &run);
    assert!(is_limited(&done));
    assert_eq!(run.scripts().len(), 2);
}

#[test]
fn test_only_environment_entries_are_selected() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let entries = [
        entry(1, "failed", Some("defect")),
        entry(2, "passed", None),
        limited(3),
    ];
    let flows = [
        flow(&block(&["x"]), 1),
        flow(&block(&["y"]), 2),
        flow(&block(&["z"]), 3),
    ];
    let (out, _) = f.rerun_with(&flows, &entries, &run, Some(&[]));
    assert_eq!(out[..2], entries[..2]);
    assert_eq!(out[2].status, "passed");
    let scripts = run.scripts();
    assert_eq!(scripts.len(), 1);
    assert!(scripts[0].starts_with("z;"));
}

#[test]
fn test_the_setup_runs_before_each_command_in_the_same_shell() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let flows = [flow(&block(&["echo $P", "echo $P"]), 1)];
    f.rerun_with(&flows, &[limited(1)], &run, Some(&["P=$PWD"]));
    let scripts = run.scripts();
    assert_eq!(scripts.len(), 2);
    for script in scripts {
        assert!(script.starts_with("P=$PWD; echo $P; __ft2"), "{script}");
    }
}

#[test]
fn test_a_setup_that_is_not_well_formed_reruns_no_flow_and_names_the_setup() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let flows = [flow(&block(&["a"]), 1), flow("Look.", 2)];
    let entries = [limited(1), limited(2)];
    let (out, report) = f.rerun_with(&flows, &entries, &run, None);
    assert_eq!(out, entries);
    assert!(run.untouched());
    assert_eq!(reason(&report, 0), fr::NO_SETUP_REASON);
    assert_eq!(reason(&report, 1), fr::NO_SETUP_REASON);
}

#[test]
fn test_the_script_ends_with_a_fresh_nonce_sentinel_and_a_guessed_sentinel_does_not_pass() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    let flows = [flow(&block(&["a", "a"]), 1)];
    for _ in 0..2 {
        f.rerun_with(&flows, &[limited(1)], &run, Some(&["S=1"]));
    }
    let scripts = run.scripts();
    let nonces: std::collections::HashSet<_> = run.nonces().into_iter().collect();
    assert_eq!((scripts.len(), nonces.len()), (4, 4));
    let setup = ["S=1".to_owned()];
    let whole = fr::host_script(&setup, "a");
    assert_eq!(whole, format!("{}{}", fr::HOST_SCRIPT_START, scripts[0]));
    let tail = "; __ft2=$?; printf '\\n%s:%s\\n' \"$__ft2n\" \"$__ft2\"; exit \"$__ft2\"";
    assert!(scripts[0].ends_with(tail));
    for output in ["\nabc:0\n", ""] {
        let run = FakeRun::changed(|_, ran| {
            ran.stdout = output.into();
            Ok(())
        });
        let (done, _) = f.rerun(&block(&["a"]), &run);
        assert!(is_limited(&done));
        assert!(done.summary.contains("no passing sentinel"));
    }
}

#[test]
fn test_a_sentinel_that_reports_a_failure_or_is_repeated_is_a_failure() {
    let f = Fixture::new();
    for tail in [
        "\nNONCE:1\n",
        "\nNONCE:0\nNONCE:0\n",
        "\nNONCE:0\n\nNONCE:0\n",
    ] {
        let run = FakeRun::changed(|call, ran| {
            let nonce = call.nonce().unwrap_or_default();
            ran.stdout = tail.replace("NONCE", nonce).into();
            Ok(())
        });
        let (done, _) = f.rerun(&block(&["a"]), &run);
        assert_eq!(done.status, "failed", "{tail:?}");
    }
}

#[test]
fn test_a_real_shell_passes_a_passing_command_and_never_passes_a_swallowing_setup_or_command() {
    let f = Fixture::new();
    let cleanup = "trap 'echo cleanup complete' EXIT";
    for (setup, body, status) in [
        ("P=1", "test $P = 1", "passed"),
        (":", "false", "failed"),
        ("exec true", "true", "failed"),
        ("exec env FOO=1 true", "true", "failed"),
        ("trap 'exit 0' EXIT", "false", "failed"),
        (":", "exec true", "failed"),
        (":", "kill $$", "failed"),
        (":", "printf '\\nfeedface:0\\n'; false", "failed"),
        (cleanup, "true", "passed"),
        (cleanup, "false", "failed"),
    ] {
        let run = FakeRun::changed(real_sh);
        let flows = [flow(&block(&[body]), 1)];
        let (out, _) = f.rerun_with(&flows, &[limited(1)], &run, Some(&[setup]));
        assert_eq!(out[0].status, status, "{setup}; {body}");
        assert_eq!(run.scripts().len(), 1);
    }
}

#[test]
fn a_program_of_a_command_cannot_see_the_token_and_gets_no_input() {
    let f = Fixture::new();
    let look = f.dir.write(
        "look.sh",
        "tr '\\0' '\\n' < /proc/$PPID/cmdline
tr '\\0' '\\n' < /proc/$PPID/environ
env
echo \"input:$(cat)\"
exit 3
",
    );
    let look = look.to_str().unwrap();
    for setup in [&[][..], &["set -a"]] {
        let run = FakeRun::changed(real_sh);
        let flows = [flow(&block(&[&format!("/bin/sh {look}")]), 1)];
        let (out, report) = f.rerun_with(&flows, &[limited(1)], &run, Some(setup));
        let said = String::from_utf8(out[0].log_content.clone().unwrap()).unwrap();
        assert!(said.contains(look) && said.contains(OWNER), "{said}");
        assert!(said.contains("input:\n"), "{said}");
        assert!(!said.contains(&run.nonces()[0]), "{said}");
        let commands = report.flows[0].get("commands").unwrap();
        assert!(format!("{commands:?}").contains("exit 3"), "{commands:?}");
    }
}

#[test]
fn test_a_setup_line_with_a_trailing_comment_or_a_heredoc_never_yields_a_pass() {
    let f = Fixture::new();
    for line in ["export A=1  # fixture", "cat <<EOF"] {
        let text = format!(
            "{}\n\n**A. one.** x\n\n{}",
            fenced(&[line], "host-setup", "```", ""),
            block(&["false"])
        );
        let text = format!("## Functional review checklist\n\n{text}\n");
        let setup = fr::host_setup(&text, None).unwrap();
        assert_eq!(setup, None);
        let run = FakeRun::changed(real_sh);
        let flows = [flow(&block(&["false"]), 1)];
        let (out, _) = f.rerun_with(&flows, &[limited(1)], &run, None);
        assert_eq!(out[0].status, "failed");
        assert!(run.untouched());
    }
}

#[test]
fn test_a_timeout_a_refused_unshare_and_a_clone_failure_keep_the_flow_failed() {
    let f = Fixture::new();
    let text = block(&["x"]);
    let run = FakeRun::changed(|call, ran| {
        ran.timed_out = call.script() != "true";
        Ok(())
    });
    let (done, _) = f.rerun(&text, &run);
    assert!(is_limited(&done));
    assert!(done.summary.contains("timeout"));

    let run = FakeRun::changed(|call, ran| {
        *ran = said(call, 1);
        ran.stderr = b"unshare: denied".to_vec();
        Ok(())
    });
    let (done, report) = f.rerun(&text, &run);
    assert_eq!(done, limited(1));
    let unavailable = report.unavailable.unwrap();
    assert!(unavailable.contains("PID namespace"), "{unavailable}");
    assert!(run.scripts().is_empty());

    fs::create_dir_all(f.base().join("clone/in-the-way")).unwrap();
    let run = FakeRun::new();
    let (done, report) = f.rerun(&text, &run);
    assert_eq!(done, limited(1));
    assert!(run.untouched());
    assert!(report.unavailable.unwrap().contains("no clone"));
}

#[test]
fn test_the_deadline_is_shared_by_every_command() {
    let f = Fixture::new();
    let slow = FakeRun::changed(|call, _| {
        if call.script() != "true" {
            std::thread::sleep(Duration::from_millis(1100));
        }
        Ok(())
    });
    let limits = RefCell::new(Vec::new());
    let run = |command: &HostCommand| {
        limits.borrow_mut().push(command.timeout);
        slow.run(command)
    };
    let flows = [flow(&block(&["a", "b"]), 1)];
    let (out, _) = f
        .try_with((&flows, &[limited(1)]), &run, Some(&[]), 1, "tag-1")
        .unwrap();
    assert_eq!(out[0].status, "failed");
    assert!(out[0].summary.contains("timeout"));
    assert_eq!(slow.scripts().len(), 1);
    let limits = limits.take();
    assert_eq!(limits[0], Duration::from_secs(1));
    assert!(limits[1] <= Duration::from_secs(1));
}

#[test]
fn test_the_environment_is_the_allowlist_and_the_command_is_wrapped() {
    let (f, run) = (Fixture::new(), FakeRun::new());
    f.rerun(&block(&["x"]), &run);
    let calls = run.calls.borrow();
    let call = calls.last().unwrap();
    let home = f.base().join("home");
    let path = std::env::var_os("PATH").unwrap();
    let ownership = (OWNER, "tag-1");
    assert_eq!(call.env, fr::host_rerun_env(&home, &path, ownership));
    let names: Vec<_> = call.env.keys().map(|name| name.to_str().unwrap()).collect();
    let allowed = [
        "HOME",
        "LANG",
        "LC_ALL",
        OWNER,
        "PATH",
        "TMPDIR",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
        "XDG_STATE_HOME",
    ];
    assert_eq!(names, allowed);
    for name in ["HOME", "TMPDIR", "XDG_STATE_HOME"] {
        let value = &call.env[std::ffi::OsStr::new(name)];
        assert!(Path::new(value).starts_with(&home), "{name}");
    }
    let launcher = fr::host_launcher().unwrap().unwrap();
    assert_eq!(launcher[1..], fr::UNSHARE_FLAGS);
    assert_eq!(call.argv[..7], launcher);
    assert_eq!(call.argv[7..9], ["/bin/sh", "-c"]);
    assert_eq!(call.cwd, f.base().join("clone"));
}

/// The flags of the Controller's test runner, which Python's test reads from its source.
#[test]
fn test_the_launcher_flags_are_the_test_runners() {
    let flags = "--user --map-current-user --pid --fork --kill-child --mount-proc";
    assert_eq!(fr::UNSHARE_FLAGS.join(" "), flags);
}

#[test]
fn test_the_clone_is_removed_on_every_path_except_a_breach() {
    let f = Fixture::new();
    let (text, clone) = (block(&["x"]), f.base().join("clone"));
    let (_, report) = f.rerun(&text, &FakeRun::failing("x;"));
    assert_eq!(report.removed, Some(true));
    assert!(!clone.exists());
    let refused = FakeRun::changed(|_, ran| {
        ran.exit_code = Some(1);
        Ok(())
    });
    f.rerun(&text, &refused);
    assert!(!clone.exists());

    let run = FakeRun::changed(|call, _| {
        if call.script() != "true" {
            *f.head.borrow_mut() = "moved".to_owned();
        }
        Ok(())
    });
    let (done, report) = f.rerun(&text, &run);
    assert_eq!(done, limited(1));
    assert_eq!(report.breach, ["head"]);
    assert_eq!((report.kept, report.removed), (Some(f.base()), None));
    assert!(clone.join("a.txt").exists());
    assert!(f.base().join("logs/flow-1.host.log").exists());
}

#[test]
fn test_an_exception_after_the_clone_exists_removes_it_and_reraises() {
    let f = Fixture::new();
    let boom = ControllerError::new(ErrorKind::ControllerError, "boom");
    let odd = WorkflowError::builtin("RuntimeError", "odd");
    for error in [ReviewError::Interrupted, boom.into(), odd.into()] {
        let run = FakeRun::changed(|call, _| {
            if call.script() == "true" {
                return Ok(());
            }
            assert!(f.base().join("clone").exists());
            Err(error.clone())
        });
        let run = |command: &HostCommand| run.run(command);
        let flows = [flow(&block(&["x"]), 1)];
        let answer = f.try_with((&flows, &[limited(1)]), &run, Some(&[]), 600, "tag-1");
        assert_eq!(answer.unwrap_err().to_string(), error.to_string());
        for name in ["clone", "origin.git", "home"] {
            assert!(!f.base().join(name).exists(), "{error}: {name}");
        }
        assert!(f.base().join("logs").exists());
    }
}

#[test]
fn test_the_stop_text_names_a_command_whose_sentinel_failed() {
    let f = Fixture::new();
    let run = FakeRun::changed(|_, ran| {
        ran.stdout.clear();
        Ok(())
    });
    let (_, report) = f.rerun(&block(&["a"]), &run);
    let text = fr::host_rerun_text(Some(&report.as_value())).unwrap();
    assert!(text.contains("no passing sentinel"), "{text}");
}

/// A Ctrl-C at any point leaves nothing but the logs.
#[test]
fn an_interrupted_rerun_leaves_no_clone() {
    let f = Fixture::new();
    let run = FakeRun::new();
    let run = |command: &HostCommand| run.run(command);
    let snapshot = |_: &Path, _: &[PathBuf]| Ok(fr::Snapshot::default());
    let plan = fr::HostRerun {
        setup: Some(&[]),
        runtime_root: &f.runtime(),
        job_id: JOB,
        timeout_seconds: 600,
        run: &run,
        snapshot: &snapshot,
        ownership: (OWNER, "tag-1"),
    };
    let (flows, entries) = ([flow(&block(&["x"]), 1)], [limited(1)]);
    let mut stopped = 0;
    for check in 1..100 {
        let interrupts = Interrupts::at_checks(&[check]);
        let answer = fr::host_rerun(&f.candidate, &flows, &entries, &plan, &interrupts);
        for name in ["clone", "origin.git", "home"] {
            assert!(!f.base().join(name).exists(), "check {check}: {name}");
        }
        match answer {
            Err(ReviewError::Interrupted) => stopped += 1,
            Ok((out, _)) => {
                assert_eq!(out[0].status, "passed");
                assert!(stopped > 6, "{stopped}");
                return;
            }
            Err(error) => panic!("{error}"),
        }
    }
    panic!("no end");
}

// ------------------------------------------------------------ in a real PID namespace

/// Runs the command as it is given.
fn spawn(command: &HostCommand) -> fr::Result<Ran> {
    let done = process::Command::new(&command.argv[0])
        .args(&command.argv[1..])
        .env(command.env)
        .directory(command.cwd)
        .input(
            command
                .stdin
                .map_or(Input::Null, |text| Input::Bytes(text.into())),
        )
        .timeout(command.timeout)
        .run(&Interrupts::never());
    let done = done.map_err(|e| WorkflowError::stdlib("OSError", format!("{e:?}")))?;
    Ok(Ran {
        exit_code: done.status.code().map(i64::from),
        timed_out: done.timed_out,
        stdout: done.stdout,
        stderr: done.stderr,
    })
}

/// How many processes have the tag in their environment.
fn tagged(tag: &str) -> usize {
    let tag = format!("{OWNER}={tag}\0").into_bytes();
    let processes = fs::read_dir("/proc").unwrap().flatten();
    let environments = processes.filter_map(|entry| fs::read(entry.path().join("environ")).ok());
    environments
        .filter(|env| env.windows(tag.len()).any(|part| part == tag))
        .count()
}

/// Runs the commands of one flow; `None` when this host gives an ordinary user no PID namespace, and
/// then nothing ran. The Controller makes it itself, so `sudo` cannot do it for the test.
fn in_namespace(
    f: &Fixture,
    body: &[&str],
    seconds: u64,
    tag: &str,
) -> Option<(fr::Entry, String)> {
    let flows = [flow(&block(body), 1)];
    let (mut out, report) = f
        .try_with((&flows, &[limited(1)]), &spawn, Some(&[]), seconds, tag)
        .unwrap();
    assert_eq!(report.removed, Some(true));
    let done = out.remove(0);
    if let Some(problem) = report.unavailable {
        let made = namespace::unshare(&["--pid", "--fork", "--mount-proc"], "[ $$ = 1 ]");
        assert!(made.is_none_or(|made| made[0] == "sudo"), "{problem}");
        eprintln!("skipped: {problem}");
        assert_eq!(done, limited(1));
        return None;
    }
    let log = String::from_utf8(done.log_content.clone().unwrap()).unwrap();
    Some((done, log))
}

#[test]
fn a_command_runs_in_the_clone_and_in_a_pid_namespace() {
    let f = Fixture::new();
    let clone = py_realpath(&f.base()).unwrap().join("clone");
    let body = [
        "echo pid $$; echo in $PWD; cat a.txt; echo home $HOME",
        "echo x > new; git status --short",
        "test ! -e /proc/$PPID/environ",
        "sh -c 'echo gone; exit 3'",
    ];
    let Some((done, log)) = in_namespace(&f, &body, 60, "tag-place") else {
        return;
    };
    assert!(is_limited(&done));
    assert!(done.summary.ends_with("exit 3"), "{}", done.summary);
    assert!(log.contains("\npid 1\n"), "{log}");
    let place = format!("\nin {}\nhello\n", clone.display());
    assert!(log.contains(&place), "{log}");
    assert!(log.contains("\n?? new\n"), "{log}");
    assert!(!f.dir.path().join("repo/new").exists());
    assert_eq!(f.head.borrow().as_str(), "h");
}

#[test]
fn nothing_is_left_running_after_a_command_or_its_time() {
    let f = Fixture::new();
    let tag = format!("tag-left-{}", std::process::id());
    let body = ["sleep 300 >/dev/null 2>&1 & echo started"];
    let Some((done, _)) = in_namespace(&f, &body, 60, &tag) else {
        return;
    };
    assert_eq!(done.status, "passed", "{}", done.summary);
    let start = Instant::now();
    let (done, _) = in_namespace(&f, &["echo a", "sleep 300", "echo b"], 2, &tag).unwrap();
    assert!(is_limited(&done));
    assert!(done.summary.ends_with("`sleep 300` timeout"));
    assert!(start.elapsed() < Duration::from_secs(60));
    // The kernel ends the namespace just after its first process.
    let gone = (0..100).any(|_| {
        std::thread::sleep(Duration::from_millis(50));
        tagged(&tag) == 0
    });
    assert!(gone);
}
